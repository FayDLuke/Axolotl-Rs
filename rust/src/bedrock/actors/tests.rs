use super::*;
use crate::{
    bedrock::{inventory::Change, world::BEDROCK, Player},
    config::Settings,
};
fn setup() -> Result<Game> {
    let game = Game::new(&Settings::parse("gamemode=survival\ndifficulty=normal").unwrap())?;
    for n in 0..3 {
        let p = Arc::new(Player {
            name: format!("Player{n}"),
            uuid: Uuid::from_u128(n),
            xuid: String::new(),
            skin: vec![],
        });
        game.reserve(&p, "127.0.0.1".parse()?, Default::default())?;
        game.players
            .lock()
            .unwrap()
            .get_mut(&p.uuid)
            .unwrap()
            .active = true;
    }
    Ok(game)
}
fn item(name: &str) -> Item {
    Item::by_name(name).unwrap()
}
fn give(p: &mut Slot, name: &str) {
    Arc::make_mut(&mut p.inventory)
        .apply_command(Change::Give(item(name), 1))
        .unwrap();
}
#[test]
fn boat_places_once_seats_two_and_hands_over_control() -> Result<()> {
    let g = setup()?;
    let water = crate::bedrock::states::first("water").unwrap();
    for x in -1..=1 {
        for z in 1..=8 {
            g.terrain.change([x, 4, z], AIR, water);
        }
    }
    let mut players = g.players.lock().unwrap();
    let pilot = Uuid::nil();
    let passenger = Uuid::from_u128(1);
    let p = players.get_mut(&pilot).unwrap();
    give(p, "oak_boat");
    assert!(p.use_actor_item(&g, [0, 4, 2], [0, 5, 2], 1));
    assert_eq!(p.inventory.hand().stack.count, 0);
    let id = *g.actors.pool.lock().unwrap().keys().next().unwrap();
    for n in 0..3 {
        let p = players.get_mut(&Uuid::from_u128(n)).unwrap();
        g.boat_action(id, p, false);
        assert_eq!(p.movement.vehicle, (n < 2).then_some(id));
    }
    players.get_mut(&passenger).unwrap().movement.boat_input = (0., 1., 5);
    g.tick_actors(&mut players);
    assert_eq!(players[&pilot].pose.position[2], 2.5);
    players.get_mut(&pilot).unwrap().movement.boat_input = (0., 1., 10);
    for _ in 0..10 {
        g.tick_actors(&mut players);
    }
    assert!(players[&pilot].pose.position[2] > 3.5);
    assert!(players[&pilot].pose.feet()[1] > 4.5);
    players.get_mut(&pilot).unwrap().movement.vehicle = None;
    g.tick_actors(&mut players);
    assert_eq!(players[&passenger].movement.boat_seat, Some((0, false)));
    let p = players.get_mut(&pilot).unwrap();
    g.boat_action(id, p, true);
    g.tick_actors(&mut players);
    assert!(players[&passenger].movement.vehicle.is_none());
    assert_eq!(g.drops.count(), 1);
    assert!(g.actors.pool.lock().unwrap().is_empty());
    Ok(())
}
#[test]
fn tnt_uses_one_charge_waits_eighty_ticks_and_chains() -> Result<()> {
    let g = setup()?;
    let tnt = item("tnt").block as i32;
    let obsidian = item("obsidian").block as i32;
    for (at, id) in [([0, 4, 2], tnt), ([1, 4, 2], tnt), ([-1, 4, 2], obsidian)] {
        assert!(g.terrain.change(at, AIR, id));
    }
    let mut players = g.players.lock().unwrap();
    let p = players.get_mut(&Uuid::nil()).unwrap();
    give(p, "fire_charge");
    p.damage.protection = 0;
    assert!(p.use_actor_item(&g, [0, 4, 2], [0, 5, 2], 1));
    assert_eq!(p.inventory.hand().stack.count, 0);
    assert_eq!(g.terrain.get([0, 4, 2]), AIR);
    for _ in 0..79 {
        g.tick_actors(&mut players);
    }
    assert_eq!(g.terrain.get([1, 4, 2]), tnt);
    g.tick_actors(&mut players);
    assert_eq!(g.terrain.get([1, 4, 2]), AIR);
    assert_eq!(g.terrain.get([0, 3, 2]), AIR);
    assert_eq!(g.terrain.get([0, 0, 2]), BEDROCK);
    assert_eq!(g.terrain.get([-1, 4, 2]), obsidian);
    assert!(players[&Uuid::nil()].vitals.health < 20.);
    assert_eq!(g.actors.pool.lock().unwrap().len(), 1);
    for _ in 0..30 {
        g.tick_actors(&mut players);
    }
    assert!(g.actors.pool.lock().unwrap().is_empty());
    Ok(())
}
#[test]
fn flint_wears_and_actors_persist_without_riders() -> Result<()> {
    let mut g = setup()?;
    let dir = std::env::temp_dir().join(format!("ax-actors-{}", getrandom::u64().unwrap()));
    std::fs::create_dir(&dir)?;
    g.actors.attach(&dir, &g.next_actor)?;
    let mut players = g.players.lock().unwrap();
    let p = players.get_mut(&Uuid::nil()).unwrap();
    give(p, "flint_and_steel");
    assert!(g.terrain.change([2, 4, 2], AIR, item("tnt").block as i32));
    assert!(p.use_actor_item(&g, [2, 4, 2], [2, 5, 2], 1));
    assert_ne!(p.inventory.hand().stack.item, item("flint_and_steel"));
    assert!(g.place_boat(p, [0, 4, 2], (7, false)));
    let id = *g.actors.pool.lock().unwrap().keys().last().unwrap();
    g.boat_action(id, p, false);
    assert_eq!(p.movement.vehicle, Some(id));
    g.tick_actors(&mut players);
    g.actors.save()?;
    let mut loaded = Actors::default();
    loaded.attach(&dir, &g.next_actor)?;
    let pool = loaded.pool.lock().unwrap();
    assert_eq!(pool.len(), 2);
    assert!(pool
        .values()
        .any(|a| matches!(&a.kind,Body::Boat(b) if b.variant==7 && b.riders.is_empty())));
    assert!(pool
        .values()
        .any(|a| matches!(&a.kind,Body::Tnt(t) if t.fuse==79)));
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn water_extinguishes_and_lava_hurts_survival_players() -> Result<()> {
    let game = setup()?;
    let mut players = game.players.lock().unwrap();
    let p = players.get_mut(&Uuid::nil()).unwrap();
    p.damage.protection = 0;
    let water = crate::bedrock::states::first("water").unwrap();
    let lava = crate::bedrock::states::first("lava").unwrap();
    let pos = [0, 4, 0];
    assert!(game.terrain.change(pos, AIR, lava));
    p.tick_liquid(&game.terrain);
    assert!(p.vitals.health < 20. && p.vitals.fire_ticks > 0);
    assert!(game.terrain.change(pos, lava, water));
    p.fall_distance = 12.;
    p.tick_liquid(&game.terrain);
    assert_eq!(p.vitals.fire_ticks, 0);
    assert_eq!(p.fall_distance, 0.);
    Ok(())
}

#[test]
fn underwater_explosion_leaves_blocks_intact() -> Result<()> {
    let g = setup()?;
    let water = crate::bedrock::states::first("water").unwrap();
    let pos = [0, 4, 1];
    assert!(g.terrain.change(pos, AIR, water));
    let mut players = g.players.lock().unwrap();
    let mut pool = g.actors.pool.lock().unwrap();
    explosions::explode(&g, [0.5, 4.5, 1.5], 0, &mut players, &mut pool);
    assert_eq!(g.terrain.counts().changes, 1);
    assert_eq!(g.terrain.get(pos), water);
    Ok(())
}

#[test]
fn blast_cannot_delete_filled_chests() -> Result<()> {
    use crate::bedrock::inventory::{
        containers::{Container, Contents},
        Inventory,
    };
    let g = setup()?;
    let id = item("chest").block as i32;
    let at = [1, 4, 1];
    let mut inv = Inventory::default();
    inv.apply_command(Change::Give(item("diamond"), 8)).unwrap();
    let contents = Contents::load(inv.save()?.1, Container::Chest)?;
    assert!(g.terrain.change(at, AIR, id));
    g.terrain.set_container(at, contents.clone());
    let mut players = g.players.lock().unwrap();
    let mut pool = g.actors.pool.lock().unwrap();
    explosions::explode(&g, [0.5, 4.5, 1.5], 0, &mut players, &mut pool);
    assert_eq!(g.terrain.get(at), id);
    assert!(Arc::ptr_eq(&contents, &g.terrain.container(at)));
    Ok(())
}

#[test]
fn drowning_waits_for_air_supply_and_resets_at_surface() -> Result<()> {
    let g = setup()?;
    let mut players = g.players.lock().unwrap();
    let p = players.get_mut(&Uuid::nil()).unwrap();
    p.damage.protection = 0;
    let head = cell(p.eye_pose().position);
    let water = crate::bedrock::states::first("water").unwrap();
    g.terrain.change(head, AIR, water);
    for _ in 0..319 {
        p.tick_liquid(&g.terrain);
    }
    assert_eq!(p.vitals.health, 20.);
    p.tick_liquid(&g.terrain);
    assert_eq!(p.vitals.health, 18.);
    g.terrain.change(head, water, AIR);
    p.tick_liquid(&g.terrain);
    assert_eq!(p.submerged_ticks, 0);
    Ok(())
}
#[test]
fn pearl_hits_wall_and_lands_in_clear_space_once() -> Result<()> {
    let g = setup()?;
    let mut players = g.players.lock().unwrap();
    players.retain(|id, _| id.is_nil());
    let p = players.get_mut(&Uuid::nil()).unwrap();
    give(p, "ender_pearl");
    p.damage.protection = 0;
    p.pose.rotation = [0.; 3];
    let held = item("ender_pearl");
    p.click_air(&g, 0, (held.id, 1), false, &mut vec![]);
    assert!(g.actors.pool.lock().unwrap().is_empty());
    p.click_air(&g, 0, (held.id, 0), false, &mut vec![]);
    assert_eq!(p.inventory.hand().stack.count, 0);
    g.terrain.change([0, 5, 4], AIR, BEDROCK);
    for _ in 0..4 {
        g.tick_actors(&mut players);
    }
    let p = &players[&Uuid::nil()];
    assert_eq!(p.pose.block()[2], 3);
    assert_eq!(p.vitals.health, 15.);
    assert!(g.actors.pool.lock().unwrap().is_empty());
    Ok(())
}
#[test]
fn bow_requires_ammo_and_charge_and_cannot_shoot_through_stone() -> Result<()> {
    let g = setup()?;
    let mut players = g.players.lock().unwrap();
    players.retain(|id, _| id.is_nil());
    let p = players.get_mut(&Uuid::nil()).unwrap();
    give(p, "bow");
    let bow = (item("bow").id, 0);
    p.pose.rotation = [0.; 3];
    for ticks in [20, 1, 20] {
        if ticks == 1 {
            give(p, "arrow");
        }
        p.click_air(&g, 0, bow, false, &mut vec![]);
        for _ in 0..ticks {
            p.tick_food();
        }
        p.release_bow(&g, 0, bow);
    }
    assert_eq!(g.actors.pool.lock().unwrap().len(), 1);
    assert_eq!(p.inventory.save()?.1.len(), 1);
    assert_ne!(p.inventory.hand().stack.item, item("bow"));
    g.terrain.change([0, 5, 2], AIR, BEDROCK);
    g.tick_actors(&mut players);
    assert!(g.actors.pool.lock().unwrap().is_empty());
    Ok(())
}
#[test]
fn splash_potion_uses_server_meta_and_radius() -> Result<()> {
    let g = setup()?;
    let mut players = g.players.lock().unwrap();
    players.get_mut(&Uuid::from_u128(2)).unwrap().pose.position[0] = 30.;
    let p = players.get_mut(&Uuid::nil()).unwrap();
    p.pose.rotation = [90., 0., 0.];
    give(p, "splash_swiftness_potion");
    let held = p.inventory.hand().stack.item;
    assert_eq!(held.identifier(), Some("splash_potion"));
    p.click_air(&g, 0, (held.id, held.meta.into()), false, &mut vec![]);
    for _ in 0..5 {
        g.tick_actors(&mut players);
    }
    assert_eq!(players[&Uuid::nil()].effects.level(1), 1.);
    assert_eq!(players[&Uuid::from_u128(2)].effects.level(1), 0.);
    Ok(())
}
#[test]
fn redstone_and_fire_prime_tnt_only_once() -> Result<()> {
    let g = setup()?;
    let tnt = item("tnt").block as i32;
    for (i, n) in ["redstone_block", "fire"].iter().enumerate() {
        let x = 4 * i as i32;
        g.terrain.change([x, 4, 1], AIR, tnt);
        g.terrain
            .change([x, 4, 2], AIR, crate::bedrock::states::first(n).unwrap());
    }
    for _ in 0..48 {
        g.tick_blocks(std::iter::empty());
    }
    assert_eq!(g.actors.pool.lock().unwrap().len(), 2);
    Ok(())
}

#[test]
fn dispenser_primes_tnt_only_with_free_space() -> Result<()> {
    let g = setup()?;
    let target = [4, 5, 1];
    g.terrain.change(target, AIR, BEDROCK);
    assert_eq!(g.dispense([4, 5, 0], target, item("tnt")), Some(false));
    assert!(g.actors.pool.lock().unwrap().is_empty());
    g.terrain.change(target, BEDROCK, AIR);
    assert_eq!(g.dispense([4, 5, 0], target, item("tnt")), Some(true));
    let pool = g.actors.pool.lock().unwrap();
    let actor = pool.values().next().unwrap();
    assert_eq!(cell(actor.position), target);
    assert!(matches!(&actor.kind,Body::Tnt(t) if t.fuse==80));
    Ok(())
}

#[test]
fn burning_arrows_prime_once_unless_extinguished() -> Result<()> {
    for wet in [false, true] {
        let g = setup()?;
        let mut players = g.players.lock().unwrap();
        players.clear();
        let pos = [5, 5, 4];
        g.terrain.change(pos, AIR, item("tnt").block as i32);
        g.terrain.change(
            [5, 5, 2],
            AIR,
            crate::bedrock::states::first("fire").unwrap(),
        );
        if wet {
            g.terrain.change(
                [5, 5, 3],
                AIR,
                crate::bedrock::states::first("water").unwrap(),
            );
        }
        for _ in 0..2 {
            assert_eq!(g.dispense([5, 5, 0], [5, 5, 1], item("arrow")), Some(true));
        }
        for _ in 0..3 {
            g.tick_actors(&mut players);
        }
        let pool = g.actors.pool.lock().unwrap();
        assert_eq!(g.terrain.get(pos) == AIR, !wet);
        assert_eq!(pool.len(), usize::from(!wet));
        assert!(pool.values().all(|a| matches!(a.kind, Body::Tnt(_))));
    }
    Ok(())
}

#[test]
fn riders_stay_afloat_on_deep_water_and_across_a_gap() -> Result<()> {
    use crate::bedrock::states;
    for name in [
        "oak_boat",
        "bamboo_raft",
        "oak_chest_boat",
        "bamboo_chest_raft",
    ] {
        let g = setup()?;
        let water = states::first("water").unwrap();
        for y in 4..=5 {
            for x in -1..=1 {
                for z in 1..=16 {
                    // Only the sides of the hull touch the top layer.
                    if y == 5 && x == 0 {
                        continue;
                    }
                    g.terrain.change([x, y, z], AIR, water);
                }
            }
        }
        let mut players = g.players.lock().unwrap();
        let p = players.get_mut(&Uuid::nil()).unwrap();
        give(p, name);
        assert!(p.use_actor_item(&g, [-1, 5, 2], [0, 6, 2], 1));
        assert_eq!(p.inventory.hand().stack.count, 0);
        let id = *g.actors.pool.lock().unwrap().keys().next().unwrap();
        g.boat_action(id, p, false);
        assert_eq!(p.movement.vehicle, Some(id));
        let passenger = players.get_mut(&Uuid::from_u128(1)).unwrap();
        g.boat_action(id, passenger, false);
        assert_eq!(
            passenger.movement.vehicle.is_some(),
            !name.contains("chest")
        );
        for tick in 0..160 {
            if tick == 100 {
                players.get_mut(&Uuid::nil()).unwrap().movement.boat_input = (0., 1., 20);
            }
            g.tick_actors(&mut players);
            let pos = g.actors.pool.lock().unwrap()[&id].position;
            assert!(
                (pos[1] - (fluids::surface(5, water) - 0.25)).abs() < 0.001,
                "{name} tick {tick}: {pos:?}"
            );
            assert_eq!(players[&Uuid::nil()].movement.vehicle, Some(id));
        }
        assert!(players[&Uuid::nil()].pose.position[2] > 7.);
    }
    Ok(())
}

#[test]
fn chest_variants_match_the_catalog_and_empty_chest_survives_reload() -> Result<()> {
    for (id, name) in [
        "oak_chest_boat",
        "spruce_chest_boat",
        "birch_chest_boat",
        "jungle_chest_boat",
        "acacia_chest_boat",
        "dark_oak_chest_boat",
        "mangrove_chest_boat",
        "bamboo_chest_raft",
        "cherry_chest_boat",
        "pale_oak_chest_boat",
        "poplar_chest_boat",
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(item(name).identifier(), Some(name));
        let id = id as u8;
        assert_eq!(boats::variant(name), Some((id, true)));

        let mut boat = boats::Boat::default();
        boat.variant = id;
        boat.cargo = Some(Arc::default());
        let data = serde_json::to_vec(&boat)?;
        let loaded: boats::Boat = serde_json::from_slice(&data)?;
        assert_eq!(loaded.variant, id);
        assert!(loaded.cargo.unwrap().empty());
    }
    let old: boats::Boat = serde_json::from_str(r#"{"variant":2}"#)?;
    assert!(old.cargo.is_none());
    assert_eq!(serde_json::to_string(&old)?, r#"{"variant":2}"#);
    Ok(())
}
