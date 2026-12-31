//! Opt-in example. Keep the 9 by 9 area centred at (0,0) unchanged.
use axolotl_sdk::{Action, Event, PlayerEvent, Priority};

fn handle(player: PlayerEvent) -> Vec<Action> {
    match player.event {
        Event::BlockBreak { block, .. } | Event::BlockPlace { block, .. }
            if block.position[0].unsigned_abs() <= 4 && block.position[2].unsigned_abs() <= 4 =>
        {
            vec![
                Action::SetCancelled(true),
                Action::Message("Protected area".into()),
            ]
        }
        _ => Vec::new(),
    }
}

axolotl_sdk::player_plugin!(handle, Priority::High, false);
