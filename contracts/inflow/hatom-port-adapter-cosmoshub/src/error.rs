use cosmwasm_std::{OverflowError, StdError};
use thiserror::Error;

#[derive(Error, Debug, PartialEq)]
pub enum ContractError {
    #[error("{0}")]
    Std(#[from] StdError),

    #[error("{0}")]
    Overflow(#[from] OverflowError),

    #[error("At least one admin should be set")]
    AtLeastOneAdmin {},

    #[error("Unauthorized - only admins can call this function")]
    UnauthorizedAdmin {},

    #[error("Unauthorized - only the operator can call this function")]
    UnauthorizedOperator {},

    #[error("Reference {reference} is outside the allowed range {min} to {max}")]
    ReferenceStepTooLarge {
        reference: String,
        min: String,
        max: String,
    },

    #[error("Reference updated too soon: next update allowed at {next_allowed} (seconds)")]
    ReferenceUpdateTooSoon { next_allowed: u64 },

    #[error("Unauthorized - only a registered depositor can call this function")]
    Unauthorized {},

    #[error("Depositor not registered: {depositor_address}")]
    DepositorNotRegistered { depositor_address: String },

    #[error("Depositor already registered: {depositor_address}")]
    DepositorAlreadyRegistered { depositor_address: String },

    #[error("Invalid funds: expected exactly one coin, got {count}")]
    InvalidFunds { count: usize },

    #[error("Zero amount not allowed")]
    ZeroAmount {},

    #[error("Insufficient balance for withdrawal")]
    InsufficientBalance {},

    #[error("Admin already exists: {admin}")]
    AdminAlreadyExists { admin: String },

    #[error("Admin not found: {admin}")]
    AdminNotFound { admin: String },

    #[error("Cannot remove the last admin")]
    CannotRemoveLastAdmin {},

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
