use cosmwasm_std::{OverflowError, StdError};
use thiserror::Error;

pub use basic_adapter_cosmoshub::error::ContractError as BasicAdapterError;

#[derive(Error, Debug, PartialEq)]
pub enum ContractError {
    #[error("{0}")]
    Std(#[from] StdError),

    #[error("{0}")]
    Overflow(#[from] OverflowError),

    #[error("{0}")]
    Basic(#[from] BasicAdapterError),

    #[error("This port only holds {expected}, got {denom}")]
    WrongDenom { expected: String, denom: String },

    #[error("This port serves a single depositor; {existing} is already registered")]
    SingleDepositor { existing: String },

    #[error(
        "Release of {amount}: the port holds {held} and was sent {base_sent} to mint the rest"
    )]
    CannotRelease {
        amount: String,
        held: String,
        base_sent: String,
    },

    #[error("Unexpected funds: {0}")]
    UnexpectedFunds(String),
}
