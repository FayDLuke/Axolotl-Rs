use super::*;
use crate::{
    bedrock::{
        world::{AIR, DIRT},
        Player,
    },
    config::Settings,
};
use uuid::Uuid;

fn setup() -> anyhow::Result<Game> {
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
        "chicken",
        "pig 1",
        "cow 1 2 3 extra",
        "pig NaN 4 1",
        "sheep 1 3 1",
        "cow 1 319 1",
    ] {
        assert!(game.summon(None, args).is_err(), "{args}");
    }
    assert!(game.animals.0.lock().unwrap().is_empty());
    game.access
        .write()
        .unwrap()
        .operators
        .insert("alice".into());
    assert!(game
        .targeted(Some("Alice"), "summon", "minecraft:pig ~ ~ ~2")
        .starts_with("Summoned"));
    assert!(game.animals.occupies([0, 4, 2]));
    assert!(!game.animals.occupies([0, 5, 2]));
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
        assert!(game.terrain.change([0, 4, 2], AIR, DIRT));
        for _ in 0..60 {
            animal.step(&game, &players);
        }
        assert!(animal.position[2] >= 3.45 - 0.001);
        assert!(!animal.reachable(&game, &players[&Uuid::nil()]));
        assert!(game.terrain.change([0, 4, 2], DIRT, AIR));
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
    sheep.interact(&game, player);
    let worn = player.inventory.hand();
    assert_ne!(original, worn);
    sheep.interact(&game, player);
    assert_eq!(player.inventory.hand(), worn);
    assert_eq!(game.drops.count(), 1);
    assert!(sheep.sheared);
    assert_eq!(sheep.loot(false).len(), 1);
    sheep.motion.grazing = 40;
    for _ in 0..39 {
        sheep.step(&game, &players);
    }
    assert!(sheep.sheared);
    sheep.step(&game, &players);
    assert!(!sheep.sheared);
    assert_eq!(
        sheep.loot(false)[1].item,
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
        cow.interact(&game, player);
        assert_eq!(player.inventory.hand().stack.count, 2);
    }
    game.targeted(None, "clear", "Alice dirt");
    {
        let mut players = game.players.lock().unwrap();
        let player = players.get_mut(&Uuid::nil()).unwrap();
        cow.interact(&game, player);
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
            let drops = mob.loot(cooked);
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
