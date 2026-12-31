//! Opt-in example of a chat listener and a per-player form callback.
use axolotl_sdk::{json, Action, Event, PlayerEvent};

fn handle(player: PlayerEvent) -> Vec<Action> {
    match player.event {
        Event::Join => vec![Action::Message(format!("Hi {}, type !menu", player.name))],
        Event::Chat {
            message,
            cancelled: false,
        } if message == "!menu" => vec![
            Action::CancelChat,
            Action::SendForm {
                tag: "welcome".into(),
                form: json!({
                    "type":"modal","title":"Axolotl","content":"Show your name?",
                    "button1":"Yes","button2":"No"
                }),
            },
        ],
        Event::FormResponse { tag, data } if tag == "welcome" => {
            let message = match data.as_bool() {
                Some(true) => player.name,
                Some(false) => "No".into(),
                None if data.is_null() => "Closed".into(),
                None => return vec![],
            };
            vec![Action::Message(message)]
        }
        _ => vec![],
    }
}

axolotl_sdk::player_plugin!(handle);
