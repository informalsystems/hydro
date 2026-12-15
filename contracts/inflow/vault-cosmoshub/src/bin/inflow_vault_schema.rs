use cosmwasm_schema::write_api;
use interface::inflow_vault::{ExecuteMsg, QueryMsg};
use vault_cosmoshub::migration::migrate::MigrateMsg;
use vault_cosmoshub::msg::InstantiateMsg;

fn main() {
    write_api! {
        instantiate: InstantiateMsg,
        execute: ExecuteMsg,
        query: QueryMsg,
        migrate: MigrateMsg,
    };
}
