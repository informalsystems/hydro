use cosmwasm_std::{OverflowError, StdError, Uint128};
use cw_utils::PaymentError;
use thiserror::Error;

#[derive(Error, Debug, PartialEq)]
pub enum ContractError {
    #[error("{0}")]
    Std(#[from] StdError),

    #[error("{0}")]
    Overflow(#[from] OverflowError),

    #[error("{0}")]
    Payment(#[from] PaymentError),

    #[error("The hold duration must be positive")]
    InvalidHold {},

    #[error("The vault has no port for {denom}")]
    NoPort { denom: String },

    #[error("The lock exits in {denom} or {deposit_denom} only, got {requested}")]
    InvalidDenom {
        denom: String,
        deposit_denom: String,
        requested: String,
    },

    #[error("Amount must be positive")]
    ZeroAmount {},

    #[error("At most {max} open entries per owner")]
    TooManyEntries { max: usize },

    #[error("Requested {requested} shares, {available} available")]
    InsufficientShares {
        requested: Uint128,
        available: Uint128,
    },

    #[error("The vault deposit minted no shares")]
    NoSharesMinted {},

    #[error("Unknown reply id {id}")]
    UnknownReply { id: u64 },
}
