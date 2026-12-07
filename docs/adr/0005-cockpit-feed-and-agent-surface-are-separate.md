# The cockpit feed and the agent surface are separate

The factory speaks to two readers with different needs, so it keeps two surfaces. The cockpit feed (`factory cockpit --json`, which the CockPit tablet renders) is built for the owner's glance: what is up or down, how loaded the machine is, each harness's quota, and the work in counts (leads by state, how many wait and how long the oldest has). It names no holder, slot owner or waiter. The agent surface (`factory status --json` and the stats store) keeps every lead, wait, holder, slot and learned need, for agents and for tuning the factory. This supersedes ADR 0001's single bar feed. That feed served a status bar and grew a row for every wait and slot, which the owner found to be noise on the tablet. 0001's principle stands: the factory measures, and the display only renders.

## Considered Options

- **One detailed feed, with the CockPit hiding rows.** Rejected: the CockPit renders whatever sections it gets, so filtering there would give it feed-specific logic, and every new detail row would reach the tablet until someone filtered it out.

## Consequences

- The feed's contract is owned in the CockPit repo (`contract/`). Factory's tests check against it, not against a fixture copied from Zenith.
- `factory bar` stays as an alias for one release while the CockPit host switches to `factory cockpit`.
- Something that is fine shows as one tone. Only what is down gets a row of its own.
