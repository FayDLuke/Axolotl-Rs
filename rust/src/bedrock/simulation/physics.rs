//! Scheduled, one-cell falls keep the existing atomic block update and
//! chunk persistence path, including across the lower world boundary.
use super::*;
use crate::bedrock::fluids::{adjacent, liquid};
use std::sync::LazyLock;

static FLAMMABLE: LazyLock<HashMap<&str, u32>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../protocol/2259/flammable.json")).unwrap()
});
pub(super) fn falling(id: i32) -> bool {
    states::name(id).is_some_and(|n| {
        matches!(
            n,
            "sand"
                | "red_sand"
                | "gravel"
                | "anvil"
                | "chipped_anvil"
                | "damaged_anvil"
                | "dragon_egg"
        ) || n.ends_with("_concrete_powder")
    })
}
impl Game {
    pub(super) fn physics(&self, pos: Pos, id: i32) {
        let world = &self.terrain;
        let below = adjacent(pos)[0];
        let under = world.get(below);
        let name = states::name(id).unwrap();
        if name == "fire" {
            let eternal = matches!(label(under), Some("netherrack" | "magma"));
            let age = number(id, "age").unwrap_or(0);
            let mut fuel = false;
            for p in adjacent(pos) {
                let other = world.get(p);
                if states::name(other) == Some("water") {
                    world.change(pos, id, AIR);
                    return;
                }
                if states::name(other) == Some("tnt") {
                    self.prime_automatic(p, other);
                }
                let Some(chance) = label(other).and_then(|n| FLAMMABLE.get(n)) else {
                    continue;
                };
                fuel = true;
                if self.listeners.is_empty()
                    && roll(300) < *chance
                    && world.dependent(p, other).is_none()
                {
                    world.change(p, other, states::first("fire").unwrap());
                }
            }
            if !eternal {
                if age == 15 || (!fuel && (age >= 3 || under == AIR)) || liquid(under).is_some() {
                    world.change(pos, id, AIR);
                } else if let Some(next) = set(id, "age", age + 1) {
                    world.change(pos, id, next);
                }
            }
            return;
        }
        if let Some(base) = name.strip_suffix("_powder") {
            if adjacent(pos)
                .into_iter()
                .any(|p| states::name(world.get(p)) == Some("water"))
            {
                if let Some(item) = Item::by_name(base).filter(|i| i.block != 0) {
                    world.change(pos, id, item.block as i32);
                    return;
                }
            }
        }
        if below[1] < -64 {
            world.change(pos, id, AIR);
        } else if under == AIR || liquid(under).is_some() || states::name(under) == Some("fire") {
            world.change_all(&[(pos, id, AIR), (below, under, id)]);
        }
    }
    pub(super) fn grow_column(&self, [x, y, z]: Pos, id: i32) {
        let world = &self.terrain;
        let kind = states::name(id);
        let above = [x, y + 1, z];
        if world.get(above) != AIR
            || (1..=2).all(|n| states::name(world.get([x, y - n, z])) == kind)
        {
            return;
        }
        if kind == Some("cactus") && adjacent(above)[2..].iter().any(|&p| world.get(p) != AIR) {
            return;
        }
        let age = number(id, "age").unwrap();
        if age == 15 {
            let seed = set(id, "age", 0).unwrap();
            world.change_all(&[([x, y, z], id, seed), (above, AIR, seed)]);
        } else {
            world.change([x, y, z], id, set(id, "age", age + 1).unwrap());
        }
    }
}
