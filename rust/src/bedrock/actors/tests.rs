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
    assert!(g.place_boat(p, [0, 4, 2], 7));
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
