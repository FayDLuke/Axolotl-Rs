//! ItemEntity::tryMergeInto. The player and drop locks cover the entire
//! movement, merge and pickup pass. Viewers only see the resulting stacks.
use super::{Entity, Payload, Stack};
use std::collections::BTreeMap;

// Two 0.25-wide item boxes, one expanded by 0.5 in all directions.
const REACH: f32 = 0.75;

impl Entity {
    fn candidate(&self) -> Option<&Stack> {
        match &self.payload {
            Payload::Item(stack) if self.taken.is_none() && stack.count < stack.item.limit() => {
                Some(stack)
            }
            _ => None,
        }
    }

    pub(super) fn checks_merge(&self) -> bool {
        // Lifetime has already been decremented for this tick.
        self.lifetime % 2 == 1
            && (!self.grounded || self.velocity != [0.; 3])
            && self.candidate().is_some()
    }
}

pub(super) fn nearby(drops: &mut BTreeMap<u32, Entity>, moving: &[u32]) {
    if moving.is_empty() || drops.len() < 2 {
        return;
    }
    // Search a narrow range of X for the same item type. Stationary
    // stacks can receive a merge without initiating a search each tick.
    let mut index: Vec<_> = drops
        .iter()
        .filter_map(|(&id, e)| Some((e.candidate()?.item.id, e.position[0], id)))
        .collect();
    index.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut group = Vec::new();
    for &id in moving {
        let Some(origin) = drops.get(&id) else {
            continue;
        };
        let Some(stack) = origin.candidate() else {
            continue;
        };
        let [x, y, z] = origin.position;
        let limit = stack.item.limit();
        let start = index.partition_point(|&(kind, a, _)| {
            kind < stack.item.id || (kind == stack.item.id && x - a >= REACH)
        });
        let mut target = id;
        let mut largest = stack.count;
        group.clear();
        group.push(id);
        for &(kind, a, other) in &index[start..] {
            if kind != stack.item.id || a - x >= REACH {
                break;
            }
            if other == id {
                continue;
            }
            let Some(entity) = drops.get(&other) else {
                continue;
            };
            if (y - entity.position[1]).abs() >= REACH || (z - entity.position[2]).abs() >= REACH {
                continue;
            }
            let Some(candidate) = entity.candidate() else {
                continue;
            };
            if candidate.item != stack.item || candidate.count > limit - stack.count {
                continue;
            }
            group.push(other);
            if candidate.count > largest {
                largest = candidate.count;
                target = other;
            }
        }
        for &source in &group {
            if source == target || drops[&source].count() > limit - largest {
                continue;
            }
            let merged = drops.remove(&source).unwrap();
            let receiver = drops.get_mut(&target).unwrap();
            let Payload::Item(item) = &mut receiver.payload else {
                unreachable!()
            };
            item.count += merged.count();
            largest = item.count;
            receiver.delay = receiver.delay.max(merged.delay);
            receiver.lifetime = receiver.lifetime.max(merged.lifetime);
            if largest == limit {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::inventory::Item;

    fn dirt(count: u8, x: f32) -> Entity {
        Entity::new(
            Stack::loose(Item::by_name("dirt").unwrap(), count),
            [x, 4., 0.],
            [0.; 3],
            10,
        )
    }

    #[test]
    fn larger_stack_keeps_location_longest_lifetime_and_pickup_delay() {
        let mut a = dirt(3, -0.3);
        a.delay = 40;
        let mut b = dirt(55, 0.1);
        b.grounded = true;
        b.lifetime = 50;
        let mut drops = BTreeMap::from([(1, a), (2, b), (3, dirt(6, 0.2)), (4, dirt(2, -0.1))]);
        nearby(&mut drops, &[1, 3, 4]);
        assert_eq!(drops.len(), 2);
        assert_eq!(drops[&2].position, [0.1, 4., 0.]);
        assert_eq!((drops[&2].delay, drops[&2].lifetime), (40, 6000));
        assert_eq!(
            drops.values().map(|e| u32::from(e.count())).sum::<u32>(),
            66
        );
        assert!(drops.values().all(|e| e.count() <= 64));
    }

    #[test]
    fn ignore_incompatible_distant_taken_full_and_orb_entities() {
        let mut drops = BTreeMap::from([
            (1, dirt(40, 0.)),
            (2, dirt(25, 0.)),
            (3, dirt(64, 0.)),
            (4, dirt(1, REACH)),
            (5, dirt(1, 0.)),
            (6, dirt(1, 0.)),
            (7, dirt(1, 0.)),
            (8, Entity::orb(1, [0., 4., 0.])),
            (
                9,
                Entity::new(
                    Stack::loose(Item::by_name("sand").unwrap(), 1),
                    [0., 4., 0.],
                    [0.; 3],
                    0,
                ),
            ),
        ]);
        drops.get_mut(&5).unwrap().position[1] += REACH;
        drops.get_mut(&6).unwrap().position[2] -= REACH;
        drops.get_mut(&7).unwrap().taken = Some(99);
        nearby(&mut drops, &[1]);
        assert_eq!(drops.len(), 9);
        assert_eq!(drops[&1].count(), 40);
    }

    #[test]
    fn full_drop_pool_conserves_every_item_and_keeps_distinct_tags() {
        use crate::bedrock::inventory::{Change, Inventory};
        let ids: Vec<_> = (1..=super::super::MAX_DROPS as u32).collect();
        let mut drops = ids.iter().map(|&id| (id, dirt(1, 0.))).collect();
        nearby(&mut drops, &ids);
        assert_eq!(drops.len(), 8);
        assert!(drops.values().all(|e| e.count() == 64));

        let mut inventory = Inventory::default();
        for (cmd, args) in [("give", "dirt 1"), ("enchant", "vanishing")] {
            inventory
                .apply_command(Change::parse(cmd, args).unwrap())
                .unwrap();
        }
        let tagged = Entity::new(inventory.hand().stack, [0., 4., 0.], [0.; 3], 10);
        let mut pair = BTreeMap::from([(1, dirt(1, 0.)), (2, tagged)]);
        nearby(&mut pair, &[1, 2]);
        assert_eq!(pair.len(), 2);
    }

    #[test]
    fn only_moving_items_start_periodic_searches() {
        let mut e = dirt(1, 0.);
        e.lifetime = 5999;
        assert!(e.checks_merge());
        e.grounded = true;
        assert!(!e.checks_merge());
        e.velocity[0] = 0.1;
        assert!(e.checks_merge());
        e.lifetime -= 1;
        assert!(!e.checks_merge());
    }
}
