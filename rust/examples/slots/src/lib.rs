use axolotl_sdk::Counts;

fn reserve_one(mut query: Counts) -> Counts {
    query.max_players = (query.max_players.saturating_sub(1)).max(query.players);
    query
}

axolotl_sdk::query_plugin!(reserve_one);
