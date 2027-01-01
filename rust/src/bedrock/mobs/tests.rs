use super::*;
use crate::{
    bedrock::{
        world::{AIR, DIRT},
        Player,
    },
    config::Settings,
};
use uuid::Uuid;

pub(super) fn setup() -> anyhow::Result<Game> {
    let game = Game::new(&Settings::parse("gamemode=survival\npvp=off").unwrap())?;
    let player = Arc::new(Player {
        name: "Alice".into(),
        uuid: Uuid::nil(),
        skin: vec![],
        xuid: String::new(),
    });
    game.reserve(&player, "127.0.0.1".parse()?, Default::default())?;
    game.players
        .lock()
        .unwrap()
        .get_mut(&player.uuid)
        .unwrap()
        .active = true;
    Ok(game)
}

#[test]
fn summon_validates_permissions_arguments_and_capacity() -> anyhow::Result<()> {
    let game = setup()?;
    assert!(game
        .targeted(Some("Alice"), "summon", "cow")
        .contains("permission"));
    for args in [
        "",
        "not_a_mob",
        "pig 1",
        "cow 1 2 3 extra",
        "pig NaN 4 1",
        "sheep 1 3 1",
        "cow 1 319 1",
    ] {
        assert!(game.summon(None, args).is_err(), "{args}");
    }
    assert!(game.animals.actors.lock().unwrap().is_empty());
    game.access
        .write()
        .unwrap()
        .operators
        .insert("alice".into());
    assert!(game
        .targeted(Some("Alice"), "summon", "minecraft:pig ~ ~ ~2")
        .starts_with("Summoned"));
    assert!(game.animals.occupies([0, 4, 2], DIRT));
    assert!(!game.animals.occupies([0, 5, 2], DIRT));
    for _ in 1..LIMIT {
        game.summon(None, "cow").unwrap();
    }
    assert_eq!(
        game.summon(None, "sheep").unwrap_err(),
        "Animal limit reached"
    );
    Ok(())
}

#[test]
fn animals_follow_only_matching_food_and_stop_at_walls() -> anyhow::Result<()> {
    let game = setup()?;
    for (kind, bait) in [
        (Species::Cow, "wheat"),
        (Species::Sheep, "wheat"),
        (Species::Pig, "carrot"),
        (Species::Chicken, "wheat_seeds"),
    ] {
        game.targeted(None, "clear", "Alice");
        game.targeted(None, "give", &format!("Alice {bait} 1"));
        let players = game.players.lock().unwrap();
        let mut animal = Animal::new(kind, [0.5, 4., 5.5]);
        for _ in 0..20 {
            animal.step(&game, &players);
        }
        assert!(animal.position[2] < 5.);
        assert!(animal.motion.grounded);
        for x in -8..=8 {
            for y in 4..=5 {
                assert!(game.terrain.change([x, y, 2], AIR, DIRT));
            }
        }
        for _ in 0..60 {
            animal.step(&game, &players);
        }
        assert!(animal.position[2] >= 3. + kind.radius() - 0.001);
        assert!(!animal.reachable(&game, &players[&Uuid::nil()]));
        for x in -8..=8 {
            for y in 4..=5 {
                assert!(game.terrain.change([x, y, 2], DIRT, AIR));
            }
        }
        assert!(animal.reachable(&game, &players[&Uuid::nil()]));
    }
    assert!(!Species::Pig.likes(Some("minecraft:wheat")));
    assert!(!Species::Cow.likes(Some("minecraft:carrot")));
    assert!(Species::Pig.likes(Some("minecraft:potato")));
    assert!(Species::Pig.likes(Some("minecraft:beetroot")));
    Ok(())
}

#[test]
fn shearing_and_regrowth_keep_the_color_and_do_not_duplicate_wool() -> anyhow::Result<()> {
    let game = setup()?;
    game.targeted(None, "give", "Alice shears");
    let mut players = game.players.lock().unwrap();
    let mut sheep = Animal::new(Species::Sheep, [0.5, 4., 2.5]);
    sheep.color = 7;
    let player = players.get_mut(&Uuid::nil()).unwrap();
    let original = player.inventory.hand();
    sheep.interact(&game, player, 1);
    let worn = player.inventory.hand();
    assert_ne!(original, worn);
    sheep.interact(&game, player, 1);
    assert_eq!(player.inventory.hand(), worn);
    assert_eq!(game.drops.count(), 1);
    assert!(sheep.sheared);
    assert_eq!(sheep.loot(false, 0).len(), 1);
    sheep.motion.grazing = 40;
    for _ in 0..39 {
        sheep.step(&game, &players);
    }
    assert!(sheep.sheared);
    sheep.step(&game, &players);
    assert!(!sheep.sheared);
    assert_eq!(
        sheep.loot(false, 0)[1].item,
        Item::by_name("gray_wool").unwrap()
    );
    Ok(())
}

#[test]
fn cow_bucket_exchange_is_atomic_in_a_full_inventory() -> anyhow::Result<()> {
    let game = setup()?;
    game.targeted(None, "give", "Alice bucket 2");
    game.targeted(None, "give", "Alice dirt 2240");
    let mut cow = Animal::new(Species::Cow, [0.5, 4., 2.5]);
    {
        let mut players = game.players.lock().unwrap();
        let player = players.get_mut(&Uuid::nil()).unwrap();
        cow.interact(&game, player, 1);
        assert_eq!(player.inventory.hand().stack.count, 2);
    }
    game.targeted(None, "clear", "Alice dirt");
    {
        let mut players = game.players.lock().unwrap();
        let player = players.get_mut(&Uuid::nil()).unwrap();
        cow.interact(&game, player, 1);
        assert_eq!(player.inventory.hand().stack.count, 1);
    }
    assert!(game
        .targeted(None, "clear", "Alice milk_bucket 0")
        .contains("Found 1"));
    Ok(())
}

#[test]
fn meat_and_wool_follow_species_and_fire_aspect() {
    for (kind, name, max) in [
        (Species::Cow, "beef", 3),
        (Species::Pig, "porkchop", 3),
        (Species::Sheep, "mutton", 2),
    ] {
        let mob = Animal::new(kind, [0.; 3]);
        for cooked in [false, true] {
            let expected = if cooked {
                format!("cooked_{name}")
            } else {
                name.to_owned()
            };
            let drops = mob.loot(cooked, 0);
            assert_eq!(drops[0].item, Item::by_name(&expected).unwrap());
            assert!((1..=max).contains(&drops[0].count));
            if kind == Species::Pig {
                assert_eq!(drops.len(), 1);
            }
            if kind == Species::Cow && drops.len() > 1 {
                assert_eq!(drops[1].item, Item::by_name("leather").unwrap());
                assert!((1..=2).contains(&drops[1].count));
            }
        }
    }
}

#[test]
fn parents_have_one_child_with_adult_cooldown_growth_and_xp() -> anyhow::Result<()> {
    for (kind, food) in [
        (Species::Cow, "wheat"),
        (Species::Sheep, "wheat"),
        (Species::Pig, "beetroot"),
    ] {
        let game = setup()?;
        game.targeted(None, "give", &format!("Alice {food} 4"));
        let mut players = game.players.lock().unwrap();
        let player = players.get_mut(&Uuid::nil()).unwrap();
        let mut pool = game.animals.actors.lock().unwrap();
        for x in [0.5, 6.5] {
            let mut a = Animal::new(kind, [x, 4., 2.5]);
            if kind == Species::Sheep {
                a.color = 14;
            }
            a.interact(&game, player, 1);
            a.interact(&game, player, 1);
            assert_eq!(a.life.love, life::LOVE);
            pool.insert(game.next_actor.fetch_add(1, Ordering::Relaxed), a);
        }
        assert_eq!(player.inventory.hand().stack.count, 2);
        drop(pool);
        for _ in 0..200 {
            game.tick_animals(&mut players);
        }
        let mut pool = game.animals.actors.lock().unwrap();
        assert_eq!(pool.len(), 3);
        assert_eq!(game.drops.count(), 1);
        let player = players.get_mut(&Uuid::nil()).unwrap();
        for a in pool.values_mut().take(2) {
            assert_eq!(a.life.rest, life::REST);
            a.interact(&game, player, 1);
            assert_eq!(player.inventory.hand().stack.count, 2);
        }
        let child = pool.values_mut().last().unwrap();
        assert_eq!(child.species, kind);
        if kind == Species::Sheep {
            assert_eq!(child.color, 14);
        }
        assert_eq!(child.life.growth, life::GROW);
        assert_eq!(child.scale(), 0.5);
        assert!(child.loot(true, 3).is_empty());
        child.interact(&game, player, 1);
        assert_eq!(child.life.growth, 21600);
        assert_eq!(player.inventory.hand().stack.count, 1);
        child.grow(&game.terrain, 21599);
        assert!(child.baby());
        child.age(&game.terrain);
        assert!(!child.baby());
        assert_eq!(child.scale(), 1.);
    }
    Ok(())
}

#[test]
fn incompatible_or_unavailable_partners_never_produce_a_child() -> anyhow::Result<()> {
    let mut game = setup()?;
    game.settings.spawn_animals = false;
    let mut players = game.players.lock().unwrap();
    let mut pool = game.animals.actors.lock().unwrap();
    for (id, kind) in [(10, Species::Sheep), (11, Species::Cow), (12, Species::Pig)] {
        let mut a = Animal::new(kind, [0.5, 4., 2.5]);
        a.life.love = life::LOVE;
        pool.insert(id, a);
    }
    drop(pool);
    for _ in 0..life::LOVE {
        game.tick_animals(&mut players);
    }
    let pool = game.animals.actors.lock().unwrap();
    assert_eq!(pool.len(), 3);
    assert!(pool.values().all(|a| a.life.love == 0 && a.life.rest == 0));
    assert_eq!(game.drops.count(), 0);
    Ok(())
}

#[test]
fn babies_cannot_be_milked_sheared_or_saddled_and_drop_no_xp() -> anyhow::Result<()> {
    for (kind, item) in [
        (Species::Cow, "bucket"),
        (Species::Sheep, "shears"),
        (Species::Pig, "saddle"),
    ] {
        let game = setup()?;
        game.targeted(None, "give", &format!("Alice {item}"));
        let mut players = game.players.lock().unwrap();
        let p = players.get_mut(&Uuid::nil()).unwrap();
        let mut a = Animal::new(kind, [0.5, 4., 2.5]);
        a.life.growth = life::GROW;
        let original = p.inventory.hand();
        a.interact(&game, p, 1);
        assert_eq!(p.inventory.hand(), original);
        assert!(!a.sheared && !a.saddled);
        a.hit(&game, p, 10.);
        assert!(a.dying > 0);
        assert_eq!(game.drops.count(), 0);
    }
    Ok(())
}

#[test]
fn dyes_match_wool_and_grazing_obeys_griefing() -> anyhow::Result<()> {
    let mut game = setup()?;
    game.settings.mob_griefing = false;
    let mut sheep = Animal::new(Species::Sheep, [0.5, 4., 2.5]);
    sheep.color = 15;
    for (index, color) in COLORS.iter().enumerate() {
        game.targeted(None, "give", &format!("Alice {color}_dye 1"));
        let mut players = game.players.lock().unwrap();
        let player = players.get_mut(&Uuid::nil()).unwrap();
        sheep.interact(&game, player, 1);
        assert_eq!(player.inventory.hand().stack.count, 0);
        assert_eq!(sheep.color, index as u8);
        assert_eq!(
            sheep.wool(1).item,
            Item::by_name(&format!("{color}_wool")).unwrap()
        );
    }
    for grief in [false, true] {
        game.settings.mob_griefing = grief;
        sheep.sheared = true;
        sheep.motion.grazing = 1;
        sheep.step(&game, &game.players.lock().unwrap());
        assert!(!sheep.sheared);
        assert_eq!(game.terrain.get([0, 3, 2]) == DIRT, grief);
    }
    Ok(())
}

#[test]
fn animal_file_round_trip_rejects_corruption_and_skips_dying() -> anyhow::Result<()> {
    use std::fs;
    let dir = std::env::temp_dir().join(format!(
        "axolotl-animals-{}",
        uuid::Uuid::from_u128(u128::from(getrandom::u64().unwrap()))
    ));
    fs::create_dir(&dir)?;
    let mut game = setup()?;
    game.animals.attach(&dir, &game.next_actor)?;
    game.summon(None, "pig 0.5 4 2.5").unwrap();
    game.summon(None, "sheep").unwrap();
    game.summon(None, "cow").unwrap();
    {
        let mut pool = game.animals.actors.lock().unwrap();
        let mut iter = pool.values_mut();
        let pig = iter.next().unwrap();
        pig.saddled = true;
        pig.traits.climate = 2;
        pig.traits.voice = 2;
        pig.life.rest = 300;
        pig.health = 7.;
        pig.fire = 45;
        let sheep = iter.next().unwrap();
        sheep.traits.paused = true;
        sheep.life.growth = 13000;
        sheep.color = 4;
        iter.next().unwrap().dying = 5;
    }
    game.save()?;
    let mut restored = Animals::default();
    restored.attach(&dir, &game.next_actor)?;
    {
        let mut pool = restored.actors.lock().unwrap();
        assert_eq!(pool.len(), 2);
        let pig = pool.values().next().unwrap();
        assert_eq!(pig.position, [0.5, 4., 2.5]);
        assert!(pig.saddled && pig.seat.rider.is_none());
        assert_eq!((pig.traits.climate, pig.traits.voice), (2, 2));
        assert_eq!((pig.life.rest, pig.health, pig.fire), (300, 7., 45));
        let sheep = pool.values().last().unwrap();
        assert!(sheep.traits.paused);
        assert_eq!((sheep.life.growth, sheep.color), (13000, 4));
        pool.clear();
    }
    restored.save()?;
    let mut empty = Animals::default();
    empty.attach(&dir, &game.next_actor)?;
    assert!(empty.actors.lock().unwrap().is_empty());
    let file = dir.join("axolotl-animals.json");
    fs::write(&file, b"bad")?;
    assert!(Animals::default().attach(&dir, &game.next_actor).is_err());
    assert_eq!(fs::read(file)?, b"bad");
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn natural_herds_respect_daylight_player_distance_and_toggle() -> anyhow::Result<()> {
    let mut game = setup()?;
    let players = game.players.lock().unwrap();
    let mut animals = BTreeMap::new();
    game.settings.spawn_monsters = false;
    for (enabled, time, spawn) in [
        (false, 1000, false),
        (true, 15000, false),
        (true, 6000, true),
    ] {
        game.settings.spawn_animals = enabled;
        game.terrain.environment.lock().unwrap().time = time;
        game.animals.spawn_ticks.store(399, Ordering::Relaxed);
        game.spawn_herd(&mut animals, &players);
        assert_eq!(!animals.is_empty(), spawn);
    }
    assert!((1..=4).contains(&animals.len()));
    if animals.len() == 1 {
        assert_eq!(animals.values().next().unwrap().species, Species::Pig);
    }
    for a in animals.values() {
        let [x, y, z] = a.position;
        assert_eq!(y, 4.);
        assert!((24.0..=45.).contains(&(x - 0.5).hypot(z - 0.5)));
    }
    Ok(())
}

#[test]
fn saddled_pig_steers_boosts_only_once_and_dismounts_on_teleport() -> anyhow::Result<()> {
    let game = setup()?;
    game.targeted(None, "give", "Alice saddle");
    game.summon(None, "pig 0.5 4 2.5").unwrap();
    {
        let mut players = game.players.lock().unwrap();
        let mut pool = game.animals.actors.lock().unwrap();
        let (&id, pig) = pool.iter_mut().next().unwrap();
        let p = players.get_mut(&Uuid::nil()).unwrap();
        pig.interact(&game, p, id);
        assert!(pig.saddled);
        assert_eq!(p.inventory.hand().stack.count, 0);
        pig.interact(&game, p, id);
        assert_eq!(p.movement.vehicle, Some(id));
        assert_eq!(pig.seat.rider, Some((Uuid::nil(), p.actor)));
    }
    game.targeted(None, "give", "Alice carrot_on_a_stick");
    let mut players = game.players.lock().unwrap();
    let p = players.get_mut(&Uuid::nil()).unwrap();
    let initial = p.inventory.hand();
    p.boost_pig(&game);
    let worn = p.inventory.hand();
    assert_ne!(worn, initial);
    p.boost_pig(&game);
    assert_eq!(worn, p.inventory.hand());
    for _ in 0..20 {
        game.tick_animals(&mut players);
    }
    let p = players.get_mut(&Uuid::nil()).unwrap();
    assert!(p.pose.feet()[2] > 4.6);
    p.teleport(Default::default());
    game.tick_animals(&mut players);
    assert!(game
        .animals
        .actors
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .seat
        .rider
        .is_none());
    assert_eq!(players[&Uuid::nil()].pose.feet(), [0.5, 4., 0.5]);
    Ok(())
}

#[test]
fn leads_follow_break_and_return_on_logout() -> anyhow::Result<()> {
    let game = setup()?;
    game.targeted(None, "give", "Alice lead 1");
    game.summon(None, "cow 0.5 4 5.5").unwrap();
    {
        let mut players = game.players.lock().unwrap();
        let mut pool = game.animals.actors.lock().unwrap();
        let (&id, cow) = pool.iter_mut().next().unwrap();
        let p = players.get_mut(&Uuid::nil()).unwrap();
        cow.interact(&game, p, id);
        assert_eq!(cow.holder, Some(p.actor));
        assert_eq!(p.inventory.hand().stack.count, 0);
        drop(pool);
        for _ in 0..10 {
            game.tick_animals(&mut players);
        }
        assert!(game.animals.actors.lock().unwrap()[&id].position[2] < 4.5);
    }
    game.detach_animals(Uuid::nil());
    let mut players = game.players.lock().unwrap();
    let p = players.get_mut(&Uuid::nil()).unwrap();
    assert_eq!(p.inventory.hand().stack.count, 1);
    let mut pool = game.animals.actors.lock().unwrap();
    let (&id, cow) = pool.iter_mut().next().unwrap();
    cow.interact(&game, p, id);
    p.pose.position[2] = 30.;
    cow.follow_lead(&game, &players);
    assert!(cow.holder.is_none());
    assert_eq!(game.drops.count(), 1);
    Ok(())
}

#[test]
fn mixed_wool_and_fire_ticks_follow_the_parents_and_weapon() -> anyhow::Result<()> {
    assert_eq!(life::inherited(0, 14), 6);
    assert_eq!(life::inherited(14, 0), 6);
    assert_eq!(life::inherited(11, 14), 10);
    assert!([2, 5].contains(&life::inherited(2, 5)));
    let game = setup()?;
    game.targeted(None, "give", "Alice diamond_sword");
    game.targeted(None, "enchant", "Alice fire_aspect 1");
    game.targeted(None, "enchant", "Alice looting 3");
    game.summon(None, "cow").unwrap();
    let mut players = game.players.lock().unwrap();
    let p = players.get_mut(&Uuid::nil()).unwrap();
    assert_eq!(p.inventory.hand().stack.item.level("looting"), 3);
    let mut pool = game.animals.actors.lock().unwrap();
    let (&id, cow) = pool.iter_mut().next().unwrap();
    cow.hit(&game, p, 1.);
    assert_eq!(cow.fire, 80);
    drop(pool);
    for _ in 0..80 {
        game.tick_animals(&mut players);
    }
    let pool = game.animals.actors.lock().unwrap();
    assert_eq!((pool[&id].health, pool[&id].fire), (5., 0));
    Ok(())
}

#[test]
fn follows_food_over_a_step_and_around_a_column() -> anyhow::Result<()> {
    let game = setup()?;
    game.targeted(None, "give", "Alice wheat");
    let players = game.players.lock().unwrap();
    for height in [1, 2] {
        for y in 4..4 + height {
            assert!(game.terrain.change([0, y, 2], AIR, DIRT));
        }
        let mut cow = Animal::new(Species::Cow, [0.5, 4., 5.5]);
        let mut peak = 4f32;
        for _ in 0..100 {
            cow.step(&game, &players);
            peak = peak.max(cow.position[1]);
            assert!(cow.clear(&game.terrain, cow.position));
        }
        assert!(
            cow.position[2] < 2.2,
            "height={height} pos={:?}",
            cow.position
        );
        assert_eq!(peak > 4.9, height == 1);
        for y in 4..4 + height {
            assert!(game.terrain.change([0, y, 2], DIRT, AIR));
        }
    }
    Ok(())
}

#[test]
fn blocked_growth_waits_for_headroom_and_falls_do_damage() -> anyhow::Result<()> {
    let game = setup()?;
    let mut calf = Animal::new(Species::Cow, [0.5, 4., 2.5]);
    calf.life.growth = 1;
    assert!(game.terrain.change([0, 5, 2], AIR, DIRT));
    calf.age(&game.terrain);
    assert!(calf.baby());
    assert!(game.terrain.change([0, 5, 2], DIRT, AIR));
    calf.age(&game.terrain);
    assert!(!calf.baby());
    calf.position[1] = 10.;
    let players = game.players.lock().unwrap();
    for _ in 0..20 {
        calf.step(&game, &players);
    }
    assert_eq!(calf.health, 7.);
    Ok(())
}

fn fence() -> i32 {
    Item::by_name("oak_fence").unwrap().block as i32
}

#[test]
fn herds_cannot_jump_fences_but_can_exit_through_a_gap() -> anyhow::Result<()> {
    for (kind, bait) in [
        (Species::Cow, "wheat"),
        (Species::Sheep, "wheat"),
        (Species::Pig, "carrot"),
        (Species::Chicken, "wheat_seeds"),
    ] {
        let game = setup()?;
        game.targeted(None, "give", &format!("Alice {bait}"));
        let players = game.players.lock().unwrap();
        for x in -2i32..=2 {
            for z in 2..=6 {
                if x.abs() == 2 || z == 2 || z == 6 {
                    assert!(game.terrain.change([x, 4, z], AIR, fence()));
                }
            }
        }
        for baby in [true, false] {
            let mut a = Animal::new(kind, [0.5, 4., 4.5]);
            if baby {
                a.life.growth = life::GROW;
            }
            for _ in 0..80 {
                a.step(&game, &players);
                assert_eq!(a.position[1], 4.);
                assert!(a.position[2] >= 3. + kind.radius() * a.scale() - 0.001);
            }
            // The only exit faces away from the player. A greedy first
            // step toward the target gets stuck inside this enclosure.
            assert!(game.terrain.change([0, 4, 6], fence(), AIR));
            let mut exited = false;
            for _ in 0..200 {
                a.step(&game, &players);
                exited |= a.position[2] >= 7.;
                assert_eq!(a.position[1], 4.);
                assert!(a.clear(&game.terrain, a.position));
            }
            assert!(
                exited && a.position[2] < 2.2,
                "{kind:?} baby={baby} at {:?}",
                a.position
            );
            assert!(game.terrain.change([0, 4, 6], AIR, fence()));
        }
    }
    Ok(())
}

#[test]
fn reroute_if_players_close_the_way_ahead() -> anyhow::Result<()> {
    let game = setup()?;
    game.targeted(None, "give", "Alice wheat");
    let players = game.players.lock().unwrap();
    for x in -2..=2 {
        assert!(game.terrain.change([x, 4, 3], AIR, fence()));
    }
    let mut cow = Animal::new(Species::Cow, [0.5, 4., 6.5]);
    let mut turned = false;
    for _ in 0..200 {
        cow.step(&game, &players);
        let [x, y, z] = cow.position;
        assert_eq!(y, 4.);
        assert!(cow.clear(&game.terrain, cow.position));
        if !turned && (x - 0.5).abs() > 0.8 && z > 4. {
            turned = true;
            let side = if x > 0.5 { 3 } else { -3 };
            for z in 2..=5 {
                assert!(game.terrain.change([side, 4, z], AIR, fence()));
            }
        }
    }
    assert!(turned && cow.position[2] < 2.2, "{:?}", cow.position);
    Ok(())
}

#[test]
fn routing_uses_steps_and_an_uneven_bridge_instead_of_a_four_block_drop() -> anyhow::Result<()> {
    let game = setup()?;
    game.targeted(None, "give", "Alice carrot");
    let players = game.players.lock().unwrap();
    for x in -5..=5 {
        for z in 2..=3 {
            if x == 2 {
                assert!(game.terrain.change([x, 4, z], AIR, DIRT));
                continue;
            }
            for y in 0..=3 {
                let pos = [x, y, z];
                assert!(game.terrain.change(pos, game.terrain.get(pos), AIR));
            }
        }
    }
    let mut pig = Animal::new(Species::Pig, [0.5, 4., 6.5]);
    let mut bridge = false;
    for _ in 0..170 {
        pig.step(&game, &players);
        assert!(pig.position[1] >= 4.);
        if pig.block()[2] == 3 {
            assert_eq!(pig.block()[0], 2);
            bridge = true;
        }
    }
    assert!(bridge && pig.position[2] < 2.2, "{:?}", pig.position);
    Ok(())
}

#[test]
fn falling_onto_fence_stops_at_its_collision_height() -> anyhow::Result<()> {
    let game = setup()?;
    let players = game.players.lock().unwrap();
    for block in [
        fence(),
        Item::by_name("cobblestone_wall").unwrap().block as i32,
    ] {
        assert!(game.terrain.change([0, 4, 2], AIR, block));
        for y in [5.5, 5.85, 6., 7.2, 7.7, 8.1] {
            let mut sheep = Animal::new(Species::Sheep, [0.5, y, 2.5]);
            assert!(!sheep.clear(&game.terrain, [0.5, 5.49, 2.5]));
            for _ in 0..10 {
                sheep.step(&game, &players);
            }
            assert_eq!(sheep.position[1], 5.5);
            assert!(sheep.motion.grounded);
        }
        assert!(game.terrain.change([0, 4, 2], block, AIR));
    }
    Ok(())
}

#[test]
fn fences_cannot_be_placed_through_an_animal_above_the_block() -> anyhow::Result<()> {
    let game = setup()?;
    game.summon(None, "pig 0.5 5 2.5").unwrap();
    assert!(!game.animals.occupies([0, 4, 2], DIRT));
    assert!(game.animals.occupies([0, 4, 2], fence()));
    Ok(())
}

#[test]
fn chickens_lay_eggs_and_hatch_as_babies() -> anyhow::Result<()> {
    let g = setup()?;
    g.summon(None, "chicken 1 4 1").unwrap();
    g.hatch([2.5, 4., 1.5], 0);
    {
        let mut animals = g.animals.actors.lock().unwrap();
        assert_eq!(animals.len(), 2);
        for a in animals.values_mut() {
            a.lay_in = 1;
        }
    }
    g.tick_entities();
    let animals = g.animals.actors.lock().unwrap();
    assert!(animals.values().any(|a| a.baby() && a.lay_in == 1));
    assert!(animals.values().any(|a| !a.baby() && a.lay_in >= 6000));
    Ok(())
}

const PASSIVE: [Species; 4] = [Species::Cow, Species::Pig, Species::Chicken, Species::Sheep];

#[test]
fn turns_take_the_short_arc_and_walking_eases_in_and_out() {
    for kind in PASSIVE {
        let mut a = Animal::new(kind, [0.5, 4., 0.5]);
        a.yaw = 355.;
        let first = a.steer(5., 0.1, 1.);
        assert!((a.yaw - 5.).abs() < 0.001);
        let second = a.steer(5., 0.1, 1.);
        assert!(0. < first && first < second && second < 0.1);
        let stop = a.steer(5., 0., 1.);
        assert!(stop > 0. && stop < second);
        for _ in 0..10 {
            a.steer(5., 0., 1.);
        }
        assert_eq!(a.motion.steering.pace, 0.);
        a.motion.steering.look = Some([-2., 6., 0.5]);
        assert_eq!(a.steer(175., 0.1, 1.), 0.);
        assert_eq!(a.yaw, 35.);
        assert!(a.motion.steering.neck > 0.);
        assert!(a.motion.steering.pitch < 0.);
        for _ in 0..5 {
            a.steer(175., 0.1, 1.);
        }
        assert_eq!(a.yaw, 175.);
        assert_eq!(a.motion.steering.neck, -60.);
    }
}

#[test]
fn melee_push_is_directional_and_respects_sprint_enchantments_and_cooldown() -> anyhow::Result<()> {
    let game = setup()?;
    for (level, sprint, force) in [
        (0, false, 0.3),
        (0, true, 0.39),
        (1, false, 0.8),
        (2, true, 1.39),
    ] {
        if level > 0 {
            game.targeted(None, "clear", "Alice");
            game.targeted(None, "give", "Alice diamond_sword");
            game.targeted(None, "enchant", &format!("Alice knockback {level}"));
        }
        let mut players = game.players.lock().unwrap();
        for kind in PASSIVE {
            let mut a = Animal::new(kind, [3.5, 4., 4.5]);
            let p = players.get_mut(&Uuid::nil()).unwrap();
            p.movement.sprinting = sprint;
            a.hit(&game, p, 1.);
            a.hit(&game, p, 1.);
            assert_eq!(a.health, kind.health() - 1.);
            assert_eq!(a.motion.steering.hit_id, 1);
            let [dx, dy, dz] = a.motion.steering.hit_velocity;
            assert!((dx - 0.6 * force).abs() < 0.0001);
            assert!((dz - 0.8 * force).abs() < 0.0001);
            assert!((dy - force.min(0.4)).abs() < 0.0001);
            // Pulling in the opposite direction must not redirect a hit.
            a.holder = Some(p.actor);
            a.life.target = Some(p.pose.feet());
            for _ in 0..5 {
                a.step(&game, &players);
            }
            let [x, y, z] = a.position;
            assert!(((x - 3.5).hypot(z - 4.5) - force * 4.524381).abs() < 0.001);
            assert!(y > 4.);
            assert!(x > 3.5 && z > 4.5);
        }
    }
    Ok(())
}

#[test]
fn strong_hits_slide_along_fences_without_crossing_them() -> anyhow::Result<()> {
    let game = setup()?;
    for z in -2..=14 {
        assert!(game.terrain.change([1, 4, z], AIR, fence()));
    }
    let players = game.players.lock().unwrap();
    for kind in PASSIVE {
        let mut a = Animal::new(kind, [0.5, 4., 0.5]);
        a.knock_back([1., 1.], 1.39);
        for _ in 0..12 {
            a.step(&game, &players);
            assert!(a.clear(&game.terrain, a.position));
            assert!(a.position[0] + kind.radius() <= 1.0001);
        }
        assert!(a.position[2] > 2.);
    }
    Ok(())
}

#[test]
fn arrow_push_follows_flight_and_ignores_zero_damage() -> anyhow::Result<()> {
    let game = setup()?;
    game.summon(None, "chicken 0.5 4 2.5").unwrap();
    let pos = [0.5, 4.3, 2.5];
    let arrow = [-2., -0.1, 0.];
    assert!(game.projectile_animal(pos, arrow, 0, 0., false, false, 0));
    assert!(game.projectile_animal(pos, arrow, 2, 1., false, true, 0));
    let animals = game.animals.actors.lock().unwrap();
    let a = animals.values().next().unwrap();
    assert_eq!(a.motion.steering.hit_id, 1);
    assert_eq!(a.motion.steering.hit_velocity, [-1.3, 0.4, 0.]);
    Ok(())
}

fn pool(game: &Game, fluid: &str, width: i32, depth: i32) {
    let liquid = crate::bedrock::states::first(fluid).unwrap();
    for x in -width..=width {
        for z in -width..=width {
            for y in 4 - depth..4 {
                let pos = [x, y, z];
                assert!(game.terrain.change(pos, game.terrain.get(pos), liquid));
            }
        }
    }
}

#[test]
fn passive_mobs_float_below_the_waterline_and_climb_out() -> anyhow::Result<()> {
    for (kind, food) in [
        (Species::Cow, "wheat"),
        (Species::Pig, "carrot"),
        (Species::Chicken, "wheat_seeds"),
        (Species::Sheep, "wheat"),
    ] {
        let g = setup()?;
        pool(&g, "water", 3, 3);
        g.targeted(None, "give", &format!("Alice {food}"));
        let mut players = g.players.lock().unwrap();
        let mut a = Animal::new(kind, [0.5, 4., 0.5]);
        a.fire = 80;
        for _ in 0..28 {
            a.tick_contact(&g);
            a.step(&g, &players);
        }
        assert!(
            !a.motion.grounded && a.position[1] < 3.89 && a.position[1] > 3.,
            "{kind:?}: {:?}",
            a.position
        );
        assert_eq!(a.fire, 0);
        assert_eq!(a.health, kind.health());
        players.get_mut(&Uuid::nil()).unwrap().pose.position[2] = 6.5;
        for _ in 0..130 {
            a.tick_contact(&g);
            a.step(&g, &players);
            assert!(a.clear(&g.terrain, a.position));
        }
        assert!(
            a.motion.grounded && a.position[2] >= 4. && a.position[1] == 4.,
            "{kind:?}: {:?}",
            a.position
        );
    }
    Ok(())
}

#[test]
fn lava_burns_and_a_baited_cow_walks_around_it() -> anyhow::Result<()> {
    let g = setup()?;
    pool(&g, "lava", 1, 1);
    g.targeted(None, "give", "Alice wheat");
    let mut players = g.players.lock().unwrap();
    players.get_mut(&Uuid::nil()).unwrap().pose.position[2] = -3.;
    let mut cow = Animal::new(Species::Cow, [0.5, 4., 3.5]);
    for _ in 0..170 {
        cow.tick_contact(&g);
        cow.step(&g, &players);
        assert_eq!(cow.health, 10.);
    }
    assert!(cow.position[2] < -1.2, "{:?}", cow.position);
    g.summon(None, "pig 0.5 4 0.5").unwrap();
    for _ in 0..5 {
        g.tick_animals(&mut players);
    }
    {
        let animals = g.animals.actors.lock().unwrap();
        let pig = animals.values().next().unwrap();
        assert!(pig.fire > 0 && pig.position[1] < 3.89);
        assert_eq!(pig.health, 6.);
    }
    for _ in 0..45 {
        g.tick_animals(&mut players);
    }
    assert!(g.animals.actors.lock().unwrap().is_empty());
    Ok(())
}

#[test]
fn submerged_mobs_drown_but_undead_breathe_and_water_damps_hits() -> anyhow::Result<()> {
    let g = setup()?;
    pool(&g, "water", 2, 3);
    let players = g.players.lock().unwrap();
    for kind in [Species::Pig, Species::Drowned] {
        let mut a = Animal::new(kind, [0.5, 1., 0.5]);
        for _ in 0..320 {
            a.tick_contact(&g);
        }
        assert_eq!(a.health, if kind == Species::Pig { 8. } else { 20. });
        a.knock_back([1., 0.], 0.3);
        a.step(&g, &players);
        assert!((a.position[0] - 0.74).abs() < 0.001);
    }
    Ok(())
}

#[test]
fn skeleton_and_stray_shoot_through_open_space_only_with_pvp_off() -> anyhow::Result<()> {
    for kind in ["skeleton", "stray"] {
        let g = setup()?;
        g.terrain.environment.lock().unwrap().time = 15000;
        g.summon(None, &format!("{kind} 0.5 4 6.5")).unwrap();
        let mut players = g.players.lock().unwrap();
        players.get_mut(&Uuid::nil()).unwrap().damage.protection = 0;
        assert!(g.terrain.change([0, 5, 3], AIR, DIRT));
        for _ in 0..8 {
            g.tick_animals(&mut players);
            g.tick_actors(&mut players);
        }
        assert_eq!(players[&Uuid::nil()].vitals.health, 20.);
        assert!(g.terrain.change([0, 5, 3], DIRT, AIR));
        for _ in 0..30 {
            g.tick_animals(&mut players);
            g.tick_actors(&mut players);
        }
        let p = &players[&Uuid::nil()];
        assert!(p.vitals.health < 20.);
        assert_eq!(p.effects.level(2) > 0., kind == "stray");
        assert_eq!(
            g.animals
                .actors
                .lock()
                .unwrap()
                .values()
                .next()
                .unwrap()
                .health,
            20.
        );
    }
    Ok(())
}

#[test]
fn creeper_fuse_cancels_and_blast_respects_mob_griefing() -> anyhow::Result<()> {
    for grief in [false, true] {
        let mut g = setup()?;
        g.settings.mob_griefing = grief;
        g.summon(None, "creeper 0.5 4 2.5").unwrap();
        let mut players = g.players.lock().unwrap();
        players.get_mut(&Uuid::nil()).unwrap().damage.protection = 0;
        for _ in 0..15 {
            g.tick_animals(&mut players);
        }
        players.get_mut(&Uuid::nil()).unwrap().mode = GameMode::Creative;
        g.tick_animals(&mut players);
        assert_eq!(
            g.animals
                .actors
                .lock()
                .unwrap()
                .values()
                .next()
                .unwrap()
                .fuse,
            0
        );
        players.get_mut(&Uuid::nil()).unwrap().mode = GameMode::Survival;
        for _ in 0..29 {
            g.tick_animals(&mut players);
        }
        assert_eq!(g.animals.actors.lock().unwrap().len(), 1);
        g.tick_animals(&mut players);
        assert!(g.animals.actors.lock().unwrap().is_empty());
        assert!(players[&Uuid::nil()].vitals.health < 20.);
        assert_eq!(g.terrain.get([0, 3, 2]) == AIR, grief);
    }
    Ok(())
}

#[test]
fn cave_spider_poison_and_new_spawn_eggs_respect_peaceful() -> anyhow::Result<()> {
    let g = setup()?;
    g.terrain.environment.lock().unwrap().time = 15000;
    g.summon(None, "cave_spider 0.5 4 1.5").unwrap();
    let mut players = g.players.lock().unwrap();
    players.get_mut(&Uuid::nil()).unwrap().damage.protection = 0;
    g.tick_animals(&mut players);
    assert_eq!(players[&Uuid::nil()].effects.level(19), 1.);
    for (i, name) in ["skeleton", "stray", "drowned", "creeper", "cave_spider"]
        .into_iter()
        .enumerate()
    {
        let egg = format!("{name}_spawn_egg");
        assert!(Item::by_name(&egg).is_some(), "{egg}");
        assert!(g.spawn_egg(&egg, [3 + i as i32, 4, 3]));
    }
    g.terrain.environment.lock().unwrap().difficulty = 0;
    g.tick_animals(&mut players);
    assert!(g.animals.actors.lock().unwrap().is_empty());
    assert!(!g.spawn_egg("skeleton_spawn_egg", [0, 4, 2]));
    Ok(())
}

#[test]
fn flowing_water_pushes_downstream_and_shallow_liquid_checks_the_surface() -> anyhow::Result<()> {
    use crate::bedrock::states;
    let g = setup()?;
    let water = states::first("water").unwrap();
    for x in 0..3 {
        assert!(g.terrain.change(
            [x, 4, 0],
            AIR,
            states::set(water, "liquid_depth", x * 3).unwrap()
        ));
    }
    let mut cow = Animal::new(Species::Cow, [1.5, 4., 0.5]);
    cow.tick_contact(&g);
    cow.drift(&g.terrain);
    assert!(cow.position[0] > 1.5);
    cow.position = [2.5, 4.4, 0.5];
    assert!(cow.contact(&g.terrain).kind.is_none());
    cow.position[1] = 4.1;
    assert!(cow.contact(&g.terrain).kind.is_some());
    Ok(())
}

#[test]
fn drowned_can_throw_a_trident_underwater_and_remains_unburned() -> anyhow::Result<()> {
    let g = setup()?;
    pool(&g, "water", 6, 3);
    g.summon(None, "drowned 0.5 1 5.5").unwrap();
    g.animals
        .actors
        .lock()
        .unwrap()
        .values_mut()
        .next()
        .unwrap()
        .trident = true;
    let mut players = g.players.lock().unwrap();
    let player = players.get_mut(&Uuid::nil()).unwrap();
    player.pose.position[1] = 1. + crate::bedrock::world::EYE_HEIGHT;
    player.damage.protection = 0;
    for _ in 0..28 {
        g.tick_animals(&mut players);
        g.tick_actors(&mut players);
    }
    let animals = g.animals.actors.lock().unwrap();
    let a = animals.values().next().unwrap();
    assert_eq!(a.fire, 0);
    assert!(players[&Uuid::nil()].vitals.health < 20.);
    assert!(a.trident);
    assert!(Item::by_name("trident").is_some());
    Ok(())
}

#[test]
fn chasing_monster_cannot_redirect_a_hit_toward_the_attacker() -> anyhow::Result<()> {
    let game = setup()?;
    game.summon(None, "husk 0.5 4 2.5").unwrap();
    let mut players = game.players.lock().unwrap();
    {
        let mut pool = game.animals.actors.lock().unwrap();
        let a = pool.values_mut().next().unwrap();
        a.hit(&game, players.get_mut(&Uuid::nil()).unwrap(), 1.);
    }
    game.tick_animals(&mut players);
    let pool = game.animals.actors.lock().unwrap();
    let a = pool.values().next().unwrap();
    assert_eq!(a.motion.steering.hit_id, 1);
    assert!(a.position[2] > 2.75 && a.position[1] > 4.);
    Ok(())
}

// BDS measurements captured by tests/mob_probe in a separate test world.
#[derive(serde::Deserialize)]
struct Measurement {
    name: String,
    baby: bool,
    hp: f32,
    width: f32,
    height: f32,
    movement: f32,
}

fn compare_measurements(baby: bool) {
    let mut seen = std::collections::HashSet::new();
    let data = include_str!("../../../tests/bedrock_mobs_1_26_70_3.jsonl");
    for line in data.lines() {
        let row: Measurement = serde_json::from_str(line).unwrap();
        if row.baby != baby {
            continue;
        }
        let kind = Species::egg_type(&format!("{}_spawn_egg", row.name)).unwrap();
        let mut a = Animal::new(kind, [0.5, 4., 0.5]);
        if baby {
            if kind.zombie() {
                a.traits.juvenile = true;
            } else {
                a.life.growth = life::GROW;
            }
        }
        assert_eq!(a.baby(), baby);
        assert!(seen.insert(kind.name()));
        assert_eq!(
            (a.health, a.radius() * 2., a.height(), a.movement()),
            (row.hp, row.width, row.height, row.movement),
            "{kind:?}"
        );
    }
    assert_eq!(seen.len(), if baby { 7 } else { 12 });
}

#[test]
fn bedrock_12670_adult_attributes_and_collision_boxes() {
    compare_measurements(false);
}

#[test]
fn bedrock_12670_child_attributes_and_collision_boxes() {
    compare_measurements(true);
}

#[test]
fn farm_variants_grazing_and_paused_growth() -> anyhow::Result<()> {
    let g = setup()?;
    for (zone, colors) in [
        (0, [0, 15, 8, 7, 12, 6]),
        (1, [12, 7, 8, 0, 15, 6]),
        (2, [15, 8, 7, 0, 12, 6]),
    ] {
        assert_eq!(
            [81835, 81836, 86836, 91836, 96836, 99836].map(|n| behavior::wool(zone, n)),
            colors
        );
        let mut hen = Animal::new(Species::Chicken, [0.5, 4., 2.5]);
        hen.traits.climate = zone;
        assert_eq!(hen.egg(), ["egg", "brown_egg", "blue_egg"][zone as usize]);
    }
    assert!(Species::Chicken.likes(Some("minecraft:pitcher_pod")));
    g.targeted(None, "give", "Alice golden_dandelion 8");
    let mut players = g.players.lock().unwrap();
    let p = players.get_mut(&Uuid::nil()).unwrap();
    for kind in PASSIVE {
        let mut a = Animal::new(kind, [0.5, 4., 2.5]);
        a.life.growth = 200;
        a.interact(&g, p, 1);
        a.age(&g.terrain);
        assert!(a.traits.paused);
        assert_eq!(a.life.growth, 200);
        a.interact(&g, p, 1);
        a.age(&g.terrain);
        assert_eq!(a.life.growth, 199);
    }
    let grass = Item::by_name("short_grass").unwrap().block as i32;
    let mut a = Animal::new(Species::Sheep, [0.5, 4., 2.5]);
    assert!(g.terrain.change([0, 4, 2], AIR, grass));
    a.sheared = true;
    a.motion.grazing = 1;
    a.step(&g, &players);
    assert!(!a.sheared);
    assert_eq!(g.terrain.get([0, 4, 2]), AIR);
    assert_eq!(g.terrain.get([0, 3, 2]), crate::bedrock::world::GRASS_BLOCK);
    Ok(())
}

#[test]
fn underwater_and_powder_snow_conversions_keep_age_and_gear() -> anyhow::Result<()> {
    let g = setup()?;
    pool(&g, "water", 1, 3);
    let mut a = Animal::new(Species::Husk, [0.5, 1., 0.5]);
    a.traits.juvenile = true;
    a.tick_contact(&g);
    for _ in 0..599 {
        a.environment(&g);
    }
    a.motion.contact = Default::default();
    a.environment(&g);
    assert_eq!(a.traits.conversion, 0);
    a.tick_contact(&g);
    for target in [Species::Zombie, Species::Drowned] {
        for _ in 0..899 {
            a.environment(&g);
        }
        assert_ne!(a.species, target);
        a.environment(&g);
        assert_eq!(a.species, target);
        assert!(a.baby());
        assert_eq!(a.monster_xp(), 12);
    }
    let snow = crate::bedrock::states::first("powder_snow").unwrap();
    assert!(g.terrain.change([3, 4, 0], AIR, snow));
    a.trident = true;
    a.position = [3.5, 4., 0.5];
    for _ in 0..440 {
        a.environment(&g);
    }
    assert_eq!(a.species, Species::Zombie);
    assert_eq!(a.weapon(), Some("trident"));
    let mut skeleton = Animal::new(Species::Skeleton, a.position);
    for _ in 0..399 {
        skeleton.environment(&g);
    }
    assert_eq!(skeleton.species, Species::Skeleton);
    skeleton.environment(&g);
    assert_eq!(skeleton.species, Species::Stray);
    Ok(())
}

#[test]
fn both_spiders_climb_solid_walls_and_obey_ceilings() -> anyhow::Result<()> {
    let g = setup()?;
    let players = g.players.lock().unwrap();
    for x in -2..=2 {
        for y in 4..=6 {
            assert!(g.terrain.change([x, y, 1], AIR, DIRT));
        }
    }
    for kind in [Species::Spider, Species::CaveSpider] {
        let mut a = Animal::new(kind, [0.5, 4., 3.5]);
        a.motion.goal = Some([0.5, 7., 0.5]);
        a.motion.speed = 0.12;
        let mut climbed = false;
        let mut crossed = false;
        for _ in 0..48 {
            a.step(&g, &players);
            climbed |= a.motion.climbing;
            crossed |= a.position[1] >= 7. && a.position[2] < 2.;
            assert!(a.clear(&g.terrain, a.position));
        }
        assert!(
            climbed && crossed && a.position[2] < 2.,
            "{kind:?} {:?}",
            a.position
        );
        let mut blocked = Animal::new(kind, [0.5, 4., 3.5]);
        blocked.motion.goal = Some([0.5, 7., 0.5]);
        blocked.motion.speed = 0.12;
        assert!(g.terrain.change([0, 6, 2], AIR, DIRT));
        for _ in 0..50 {
            blocked.step(&g, &players);
        }
        assert!(blocked.position[1] + blocked.height() <= 6.);
        assert!(g.terrain.change([0, 6, 2], DIRT, AIR));
    }
    Ok(())
}

#[test]
fn forced_creeper_ignition_needs_no_target_and_wears_flint() -> anyhow::Result<()> {
    let g = setup()?;
    g.targeted(None, "give", "Alice flint_and_steel");
    let mut players = g.players.lock().unwrap();
    let mut a = Animal::new(Species::Creeper, [0.5, 4., 2.5]);
    let p = players.get_mut(&Uuid::nil()).unwrap();
    let hand = p.inventory.hand();
    a.interact(&g, p, 1);
    assert!(a.traits.ignited);
    assert_ne!(p.inventory.hand(), hand);
    p.mode = GameMode::Creative;
    let env = *g.terrain.environment.lock().unwrap();
    for _ in 1..29 {
        assert!(a.hunt(&g, &mut players, env, 1).is_none());
    }
    assert!(matches!(
        a.hunt(&g, &mut players, env, 1),
        Some(hostile::Attack::Blast(_))
    ));
    Ok(())
}

#[test]
fn bedrock_target_ranges_and_monster_attack_modes() -> anyhow::Result<()> {
    let g = setup()?;
    let mut players = g.players.lock().unwrap();
    let mut env = *g.terrain.environment.lock().unwrap();
    for kind in [Species::Zombie, Species::Husk] {
        let mut a = Animal::new(kind, [0.5, 4., 35.5]);
        a.hunt(&g, &mut players, env, 1);
        assert!(a.motion.target.is_some());
        a.position[2] += 0.1;
        a.hunt(&g, &mut players, env, 1);
        assert!(a.motion.target.is_none());
    }
    let mut drowned = Animal::new(Species::Drowned, [0.5, 4., 6.5]);
    drowned.trident = true;
    assert!(drowned.hunt(&g, &mut players, env, 1).is_none());
    assert!(drowned.motion.target.is_none());
    env.time = 15000;
    for _ in 0..20 {
        assert!(drowned.hunt(&g, &mut players, env, 1).is_none());
    }
    assert!(matches!(
        drowned.hunt(&g, &mut players, env, 1),
        Some(hostile::Attack::Shot(..))
    ));
    for kind in [Species::Skeleton, Species::Stray] {
        for (difficulty, delay) in [(1, 60), (2, 60), (3, 40)] {
            env.difficulty = difficulty;
            let mut a = Animal::new(kind, [0.5, 4., 6.5]);
            for tick in 1..=20 {
                assert!(a.hunt(&g, &mut players, env, 1).is_none());
                assert_eq!(a.motion.draw, Some((players[&Uuid::nil()].actor, tick)));
            }
            assert!(a.hunt(&g, &mut players, env, 1).is_some());
            assert!(a.motion.draw.is_none());
            assert_eq!(a.motion.attack_delay + 20, delay);
            a.motion.attack_delay = 0;
            a.motion.contact.submerged = true;
            assert!(a.hunt(&g, &mut players, env, 1).is_none());
            assert!(a.motion.speed > 0.);
        }
    }
    let mut a = Animal::new(Species::Creeper, [0.5, 4., 3.1]);
    for (z, fuse) in [(3.1, 0), (3., 1), (6.5, 2), (6.6, 1)] {
        a.position[2] = z;
        a.hunt(&g, &mut players, env, 1);
        assert_eq!(a.fuse, fuse);
    }
    Ok(())
}

#[test]
fn light_blocks_dark_spawns_and_distant_natural_monsters_despawn() -> anyhow::Result<()> {
    let g = setup()?;
    let players = g.players.lock().unwrap();
    let torch = crate::bedrock::states::first("torch").unwrap();
    assert!(g.terrain.change([0, 4, 0], AIR, torch));
    assert!(spawning::lit(&g.terrain, [0, 4, 6]));
    assert!(!spawning::lit(&g.terrain, [0, 4, 7]));
    let mut mob = Animal::new(Species::Zombie, [0.5, 4., 129.5]);
    assert!(!mob.despawn(&players));
    mob.traits.natural = true;
    assert!(mob.despawn(&players));
    mob.position[2] = 0.5;
    assert!(!mob.despawn(&players));
    Ok(())
}

#[test]
fn egg_configured_spawners_persist_wait_and_stop_when_broken() -> anyhow::Result<()> {
    let mut game = setup()?;
    let dir = std::env::temp_dir().join(format!("mob-spawner-{}", getrandom::u64().unwrap()));
    std::fs::create_dir(&dir)?;
    game.animals.attach(&dir, &game.next_actor)?;
    let pos = [0, 4, 4];
    let block = Item::by_name("mob_spawner").unwrap().block as i32;
    assert!(game.terrain.change(pos, AIR, block));
    assert!(!game.configure_spawner(pos, "cave_spider"));
    assert!(game.configure_spawner(pos, "cave_spider_spawn_egg"));
    game.save()?;
    let mut restored = Animals::default();
    restored.attach(&dir, &game.next_actor)?;
    game.animals = restored;
    let mut players = game.players.lock().unwrap();
    game.terrain.environment.lock().unwrap().time = 15000;
    players.get_mut(&Uuid::nil()).unwrap().mode = GameMode::Spectator;
    game.tick_animals(&mut players);
    assert_eq!(game.animals.spawners.lock().unwrap()[&pos].delay, 20);
    players.get_mut(&Uuid::nil()).unwrap().mode = GameMode::Survival;
    for _ in 0..20 {
        game.tick_animals(&mut players);
    }
    assert!((200..=800).contains(&game.animals.spawners.lock().unwrap()[&pos].delay));
    assert!(game
        .animals
        .actors
        .lock()
        .unwrap()
        .values()
        .all(|a| a.species == Species::CaveSpider));
    assert!(game.terrain.change(pos, block, AIR));
    game.tick_animals(&mut players);
    assert!(game.animals.spawners.lock().unwrap().is_empty());
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn mobs_cross_torches_grass_and_flowers_at_ground_level() -> anyhow::Result<()> {
    let g = setup()?;
    g.targeted(None, "give", "Alice wheat");
    let players = g.players.lock().unwrap();
    let mut cow = Animal::new(Species::Cow, [0.5, 4., 6.5]);
    for (z, name) in [
        (5, "torch"),
        (4, "short_grass"),
        (3, "blue_orchid"),
        (2, "cornflower"),
    ] {
        let id = Item::by_name(name).unwrap().block as i32;
        assert!(g.terrain.change([0, 4, z], AIR, id));
        assert!(cow.clear(&g.terrain, [0.5, 4., z as f32 + 0.5]));
    }
    for _ in 0..100 {
        cow.step(&g, &players);
        assert_eq!(cow.position[1], 4.);
        assert!(cow.motion.grounded);
    }
    assert!(cow.position[2] < 2.2);
    Ok(())
}

#[test]
fn blocked_draw_cancels_and_restarts_from_zero() -> anyhow::Result<()> {
    let g = setup()?;
    let mut players = g.players.lock().unwrap();
    let mut env = *g.terrain.environment.lock().unwrap();
    env.time = 15000;
    let mut a = Animal::new(Species::Skeleton, [0.5, 4., 6.5]);
    for _ in 0..19 {
        assert!(a.hunt(&g, &mut players, env, 1).is_none());
    }
    assert!(a.motion.draw.is_some());
    assert!(g.terrain.change([0, 5, 3], AIR, DIRT));
    assert!(a.hunt(&g, &mut players, env, 1).is_none());
    assert!(a.motion.draw.is_none());
    assert!(g.terrain.change([0, 5, 3], DIRT, AIR));
    for _ in 0..20 {
        assert!(a.hunt(&g, &mut players, env, 1).is_none());
    }
    assert!(matches!(
        a.hunt(&g, &mut players, env, 1),
        Some(hostile::Attack::Shot(..))
    ));
    Ok(())
}
