//! GitHub's budget, kept for the daemon's reads of it ([`Meter`]): a hold that a rate limit began is
//! in the database, so a restarted daemon asks nothing before it ends either.

use std::sync::{Arc, Mutex};

use factory_adapters::gh::Meter;
use factory_adapters::https::Https;
use factory_core::github::{Budget, Hold, Limit, local_minute};
use factory_core::timestamp::Timestamp;

use crate::clock;
use crate::lock;
use crate::paths;
use crate::store::Store;

/// The meter of github.com, from the budget `store` kept.
pub fn meter(store: Store) -> Arc<Meter> {
    let kept = store.github_budget().unwrap_or_else(|e| {
        eprintln!("factory: cannot read GitHub's budget from the database: {e}");
        Budget::default()
    });
    let store = Mutex::new(store);
    let keep = move |budget: &Budget| {
        match &budget.hold {
            Some(hold) => eprintln!("factory: {}", why(hold)),
            None => eprintln!("factory: GitHub answers again"),
        }
        if let Err(e) = lock(&store).set_github_budget(budget) {
            eprintln!("factory: cannot keep GitHub's budget: {e}");
        }
    };
    let https = paths::github_api().map(|api| Https::new(api, paths::https_again()));
    Arc::new(Meter::new(kept, clock::lab_now_ms, keep, https))
}

/// The meter of another GitHub host, whose budget is its own and lasts as long as its reader. Its
/// reads go through gh, which knows where the API of each host is.
pub fn own_meter() -> Arc<Meter> {
    Arc::new(Meter::new(
        Budget::default(),
        clock::lab_now_ms,
        |_| {},
        None,
    ))
}

/// `GitHub's API limit is used up until 04:08`, in local time.
pub fn why(hold: &Hold) -> String {
    let until = local_minute(
        hold.until,
        clock::utc_offset(Timestamp::from_unix_millis(hold.until)),
    );
    match hold.why {
        Limit::Primary => format!("GitHub's API limit is used up until {until}"),
        Limit::Secondary => format!("GitHub wants no calls until {until}"),
    }
}
