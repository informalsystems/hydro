use cosmwasm_std::{
    CheckedFromRatioError, ConversionOverflowError, OverflowError, StdError, Uint128,
};
use cw_utils::PaymentError;
use interface::inflow_vault::DeploymentTracking;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum ContractError {
    #[error("{0}")]
    Std(#[from] StdError),

    #[error("{0}")]
    PaymentError(#[from] PaymentError),

    #[error("{0}")]
    OverflowError(#[from] OverflowError),

    #[error("{0}")]
    CheckedFromRatioError(#[from] CheckedFromRatioError),

    #[error("{0}")]
    ConversionOverflowError(#[from] ConversionOverflowError),

    #[error("Unauthorized")]
    Unauthorized,

    #[error("Adapter already exists: {name}")]
    AdapterAlreadyExists { name: String },

    #[error("Adapter not found: {name}")]
    AdapterNotFound { name: String },

    #[error("Adapter not included in automated allocation: {name}")]
    AdapterNotIncludedInAutomatedAllocation { name: String },

    #[error("Insufficient vault balance: available {available}, required {required}")]
    InsufficientBalance {
        available: Uint128,
        required: Uint128,
    },

    #[error("Adapter deployment tracking mismatch: {from_adapter} is {from_tracking:?}, {to_adapter} is {to_tracking:?}. Cannot move non-deposit_denom funds between adapters with different tracking types.")]
    AdapterTrackingMismatch {
        from_adapter: String,
        to_adapter: String,
        from_tracking: DeploymentTracking,
        to_tracking: DeploymentTracking,
    },

    #[error("Zero amount not allowed")]
    ZeroAmount {},

    #[error("Migration already executed")]
    MigrationAlreadyExecuted,

    #[error("Contract is paused")]
    ContractPaused,

    #[error("No port registered for denom {denom}")]
    NoPort { denom: String },

    #[error("A port is already registered for denom {denom}")]
    PortAlreadyExists { denom: String },

    #[error("Port denom {denom} is not allowed: {reason}")]
    InvalidPortDenom { denom: String, reason: String },

    #[error("Adapter {adapter} must be Manual and NotTracked to serve as a port")]
    PortAdapterMode { adapter: String },

    #[error("Adapter {adapter} serves the port for {denom}")]
    AdapterUsedByPort { adapter: String, denom: String },

    #[error("Port adapter {adapter} prices in {port_base_denom}, the vault's deposit denom is {deposit_denom}")]
    PortBaseDenomMismatch {
        adapter: String,
        port_base_denom: String,
        deposit_denom: String,
    },

    #[error("Deposits in {denom} are disabled")]
    PortEntryDisabled { denom: String },

    #[error("Withdrawals in {denom} are disabled")]
    PortExitDisabled { denom: String },

    #[error("Only {allowed} may deposit {denom}")]
    PortDepositorNotAllowed { denom: String, allowed: String },

    #[error("Entry in {denom} can't be enabled without an allowed depositor")]
    PortEntryWithoutDepositor { denom: String },

    #[error("Port cap for {denom} exceeded: the port would hold {after}, max {max}")]
    PortMaxExceeded {
        denom: String,
        after: Uint128,
        max: Uint128,
    },

    #[error("The vault still holds {amount} {denom}")]
    PortDenomStillHeld { denom: String, amount: Uint128 },

    #[error("Cannot change the deposit denom while ports are registered")]
    PortsRegistered,

    #[error("Adapter {adapter} accepts at most {available} {denom}, {required} requested")]
    AdapterDepositCapacity {
        adapter: String,
        denom: String,
        available: Uint128,
        required: Uint128,
    },

    #[error("Adapter {name} is the Reserve adapter: it can only be moved through MoveReserve by the control center")]
    ReserveAdapterRestricted { name: String },

    #[error("A Reserve adapter must use Manual allocation: {name}")]
    ReserveAdapterMustBeManual { name: String },

    #[error("A Reserve adapter must be NotTracked: {name} (set it with SetAdapterDeploymentTracking first)")]
    ReserveAdapterMustBeNotTracked { name: String },

    #[error(
        "Only one Reserve adapter is allowed per vault; {existing} already is one (clear it first)"
    )]
    ReserveAdapterAlreadyExists { existing: String },

    #[error("This vault has no Reserve adapter")]
    NoReserveAdapter,

    #[error("Current deposit denom {denom} is still held by {holder}")]
    DepositDenomStillHeld { holder: String, denom: String },
}

pub fn new_generic_error(msg: impl Into<String>) -> ContractError {
    ContractError::Std(StdError::generic_err(msg))
}
