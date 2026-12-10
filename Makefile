.PHONY: test-unit test-e2e fmt fmt-check clippy compile compile-inner coverage schema

fmt:
	cargo fmt --all

fmt-check:
	cargo fmt --all -- --check

clippy:
	cargo clippy --all --exclude liquid-collateral --all-targets -- -D warnings

test-unit:
	cargo test --workspace --exclude test-e2e --exclude liquid-collateral --lib --no-fail-fast

# run locally: make test-e2e E2E_TESTS_MNEMONIC="24 word mnemonic"
test-e2e:
	cargo test --workspace --exclude liquid-collateral e2e --no-fail-fast -- "mnemonic: $(E2E_TESTS_MNEMONIC)"

# Note: If the neutron-org/neutron-query-relayer docker image does not exist locally, run `make build-docker-relayer` before running the interchain tests.
test-interchain:
	cd test/interchain && go test ./... -timeout 50m

coverage:
	# to install see here: https://crates.io/crates/cargo-tarpaulin
	cargo tarpaulin --workspace --exclude liquid-collateral --skip-clean --frozen --out html

compile: WORK_DIR=$(CURDIR)
compile: compile-inner

compile-inner:
	docker run --rm -v "$(WORK_DIR)":/code \
		--mount type=volume,source="$(notdir $(WORK_DIR))_cache",target=/target \
		--mount type=volume,source=registry_cache,target=/usr/local/cargo/registry \
		cosmwasm/optimizer:0.17.0

schema:
	# to install TS tooling see here: https://docs.hyperweb.io/ts-codegen
	
	cd contracts/hydro && cargo run --bin hydro_schema
	cd contracts/tribute && cargo run --bin tribute_schema
	cd contracts/dao-voting-adapter && cargo run --bin dao_voting_adapter_schema
	cd contracts/token-info-providers/st-token-info-provider && cargo run --bin st_token_info_provider_schema
	cd contracts/token-info-providers/d-token-info-provider && cargo run --bin d_token_info_provider_schema
	cd contracts/token-info-providers/h-token-info-provider && cargo run --bin h_token_info_provider_schema
	cd contracts/token-info-providers/lsm-token-info-provider && cargo run --bin lsm_token_info_provider_schema
	cd contracts/token-info-providers/lsm-hub-token-info-provider && cargo run --bin lsm_hub_token_info_provider_schema
	cd contracts/token-info-providers/trusted-derivative-token-info-provider && cargo run --bin trusted_derivative_token_info_provider_schema
	cd contracts/gatekeeper && cargo run --bin gatekeeper_schema
	cd contracts/marketplace && cargo run --bin marketplace_schema
	cd contracts/inflow/vault && cargo run --bin inflow_vault_schema
	cd contracts/inflow/vault-cosmoshub && cargo run --bin inflow_vault_schema
	cd contracts/inflow/shares-converter && cargo run --bin shares_converter_schema
	cd contracts/inflow/proxy && cargo run --bin inflow_proxy_schema
	cd contracts/inflow/control-center-registry && cargo run --bin inflow_control_center_registry_schema
	cd contracts/inflow/control-center && cargo run --bin inflow_control_center_schema
	cd contracts/inflow/user-registry && cargo run --bin inflow_user_registry_schema
	cd contracts/inflow/mars-adapter && cargo run --bin inflow_mars_adapter_schema
	cd contracts/inflow/ibc-adapter && cargo run --bin inflow_ibc_adapter_schema
	cd contracts/inflow/skip-adapter && cargo run --bin inflow_skip_adapter_schema
	cd contracts/inflow/cctp-adapter && cargo run --bin inflow_cctp_adapter_schema
	cd contracts/inflow/cctp-adapter-cosmoshub && cargo run --bin inflow_cctp_adapter_cosmoshub_schema
	cd contracts/inflow/skip-adapter-cosmoshub && cargo run --bin inflow_skip_adapter_cosmoshub_schema
	cd contracts/inflow/basic-adapter-cosmoshub && cargo run --bin inflow_basic_adapter_cosmoshub_schema
	cd contracts/inflow/hatom-port-adapter-cosmoshub && cargo run --bin inflow_hatom_port_adapter_cosmoshub_schema
	cd contracts/inflow/hatom-lock-cosmoshub && cargo run --bin inflow_hatom_lock_cosmoshub_schema
	cd contracts/inflow/ibc-eureka-adapter-cosmoshub && cargo run --bin inflow_ibc_eureka_adapter_cosmoshub_schema
	cd contracts/claim && cargo run --bin claim_schema

	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/hydro/schema NAME=HydroBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/tribute/schema NAME=TributeBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/dao-voting-adapter/schema NAME=DAOVotingAdapterBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/token-info-providers/st-token-info-provider/schema NAME=STTokenInfoProviderBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/token-info-providers/d-token-info-provider/schema NAME=DTokenInfoProviderBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/token-info-providers/h-token-info-provider/schema NAME=HTokenInfoProviderBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/token-info-providers/lsm-token-info-provider/schema NAME=LSMTokenInfoProviderBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/token-info-providers/lsm-hub-token-info-provider/schema NAME=LSMHubTokenInfoProviderBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/token-info-providers/trusted-derivative-token-info-provider/schema NAME=TrustedDerivativeTokenInfoProviderBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/gatekeeper/schema NAME=GatekeeperBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/marketplace/schema NAME=MarketplaceBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/inflow/vault/schema NAME=InflowVaultBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/inflow/vault-cosmoshub/schema NAME=InflowVaultCosmosHubBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/inflow/shares-converter/schema NAME=InflowSharesConverterBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/inflow/proxy/schema NAME=InflowProxyBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/inflow/control-center-registry/schema NAME=InflowControlCenterRegistryBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/inflow/control-center/schema NAME=InflowControlCenterBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/inflow/user-registry/schema NAME=InflowUserRegistryBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/inflow/mars-adapter/schema NAME=InflowMarsAdapterBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/inflow/ibc-adapter/schema NAME=InflowIBCAdapterBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/inflow/skip-adapter/schema NAME=InflowSkipAdapterBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/inflow/cctp-adapter/schema NAME=InflowCCTPAdapterBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/inflow/cctp-adapter-cosmoshub/schema NAME=InflowCCTPAdapterCosmosHubBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/inflow/skip-adapter-cosmoshub/schema NAME=InflowSkipAdapterCosmosHubBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/inflow/basic-adapter-cosmoshub/schema NAME=InflowBasicAdapterCosmosHubBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/inflow/hatom-port-adapter-cosmoshub/schema NAME=InflowHatomPortAdapterCosmosHubBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/inflow/hatom-lock-cosmoshub/schema NAME=InflowHatomLockCosmosHubBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/inflow/ibc-eureka-adapter-cosmoshub/schema NAME=InflowIBCEurekaAdapterCosmosHubBase
	$(MAKE) ts-codegen-inner SCHEMA_LOCATION=./contracts/claim/schema NAME=ClaimBase

ts-codegen-inner:
	npx @cosmwasm/ts-codegen@1.7.2 generate \
          --plugin client \
          --schema $(SCHEMA_LOCATION) \
          --out ./ts_types \
          --name $(NAME) \
          --no-bundle

build-docker-relayer:
	docker build -t neutron-org/neutron-query-relayer https://github.com/neutron-org/neutron-query-relayer.git#main
