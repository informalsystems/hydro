- Add ports to the Inflow Cosmos Hub vault: denoms other than the deposit denom
  (hATOM first) that the vault accepts and pays out through a port adapter, valued
  at the port's rate. Ports are registered disabled, with a cap and an optional
  allowed depositor; the deployment and adapter calls work with any port denom.
  Add the hATOM port adapter (live hATOM rate, entry fee curve, exits minting the
  shortfall from ATOM) and a Hub-only reserve adapter registry, moved only by the
  control center. The new messages are added to the shared Inflow vault
  interface (the Neutron vault refuses them); existing messages keep their JSON.
- Add the hATOM lock contract: hATOM enters the Inflow Cosmos Hub vault only
  through the lock, which holds the shares of each entry for 21 days. During the
  hold they exit through the lock in hATOM only; after it, in ATOM or hATOM, or
  are claimed to the wallet. The vault now refuses enabling entry on a port
  without an allowed depositor.
