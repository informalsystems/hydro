use cosmwasm_schema::write_api;
use vault_cosmoshub::migration::migrate::MigrateMsg;
use vault_cosmoshub::msg::{ExecuteMsg, InstantiateMsg, QueryMsg};

fn main() {
    write_api! {
        instantiate: InstantiateMsg,
        execute: ExecuteMsg,
        query: QueryMsg,
        migrate: MigrateMsg,
    };
}
