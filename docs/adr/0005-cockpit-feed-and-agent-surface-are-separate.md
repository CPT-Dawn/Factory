# The cockpit feed and the agent surface are separate

The factory speaks to two readers with different needs, so it keeps two surfaces. The cockpit feed (`factory cockpit --json`, which the CockPit tablet renders) is built for the owner's glance: what is up or down, each harness's quota, the work in counts, the repos whose CI is not green, and the Docket. It names no holder, slot owner or waiter. The agent surface (`factory status --json` and the stats store) keeps every wait, holder, slot and learned need, for agents and for tuning the factory. One feed used to serve both. It grew a row for every wait and slot, which the owner found to be noise on the tablet.

The factory measures, and the display only renders. The daemon takes, caches and keeps as history every factory measurement the owner sees at a glance, and the display holds no factory data, credentials or polling of its own. The factory is the thing being measured and improved, so its data has to live where `factory stats` can compare it, and one daemon polling each source is cheaper than a display and a daemon polling the same ones.

## Considered Options

- **One detailed feed, with the CockPit hiding rows.** Rejected: the CockPit renders whatever sections it gets, so filtering there would give it feed-specific logic, and every new detail row would reach the tablet until someone filtered it out.
- **The display polls the sources itself**, as a status bar module calling GitHub with a token would. Rejected: the data dies in the display, can't be measured, and duplicates the daemon's GitHub polling.

## Consequences

- The feed's contract is owned in the CockPit repo (`contract/`). Factory's tests check against it.
- When the daemon is down, `factory cockpit --json` still prints a valid feed that says so, and exits 0.
- Something that is fine shows as one tone. Only what is down gets a row of its own.
