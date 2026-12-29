//! A plan's share worked out for a made-up harness, Loom, whose two models list at $10 and $1 a
//! million output tokens. Every expected share is worked out by hand from what the plan moved.

use gantry_core::history::HistoryRow;
use gantry_core::stats::plans::{Plan, PlanPrice, PlanShare, Unit, ticket_costs};
use gantry_core::stats::prices::{HARNESSES, Harness, Price, Usage};
use gantry_core::stats::report::{Event, Report, Session, Store, Window};
use gantry_core::stats::share::{Spend, UsageModel};
use gantry_core::usage::WindowKind;
use serde_json::{Value, json};

const DAY: i64 = 86_400;

const BIG: Price = Price {
    family: "loom",
    version: "2-big",
    name: "Loom 2 Big",
    input: 2.0,
    cache_write_5m: 2.0,
    cache_write_1h: 2.0,
    cache_read: 0.2,
    output: 10.0,
    long: 1.0,
};

/// The one table row a new harness takes.
const LOOM: Harness = Harness {
    name: "loom",
    kinds: &["loom"],
    source: "https://loom.example/pricing",
    read_on: "2026-12-29",
    fallback: "loom",
    prices: &[
        BIG,
        Price {
            version: "2-small",
            name: "Loom 2 Small",
            input: 0.2,
            cache_read: 0.02,
            output: 1.0,
            ..BIG
        },
    ],
};

/// A million output tokens on `model`.
#[cfg(test)]
fn million(model: &str) -> Vec<Usage> {
    vec![Usage {
        model: model.to_owned(),
        output: 1_000_000,
        ..Usage::default()
    }]
}

/// An hour's session at noon of `day`.
#[cfg(test)]
fn spend(day: i64, model: &str) -> Spend {
    let noon = (day * DAY + DAY / 2) * 1000;
    Spend {
        from: noon,
        to: noon + 3_600_000,
        usage: million(model),
    }
}

/// A reading at each midnight from day 0 on, day `n` having moved the week by `moved[n]`. Each
/// week of the plan has seven readings, the first at 0%.
#[cfg(test)]
fn readings(moved: &[f64]) -> Vec<HistoryRow> {
    let mut used = 0.0;
    let row = |day: i64, week: i64, used: f64| HistoryRow {
        harness: "loom".to_owned(),
        group: None,
        window: WindowKind::Weekly,
        used_percent: used,
        resets: (week + 1) * 7 * DAY * 1000,
        seen: day * DAY * 1000,
    };
    let mut rows = vec![row(0, 0, 0.0)];
    for (day, moved) in (0..).zip(moved) {
        if day % 7 == 0 {
            used = 0.0;
            rows.push(row(day, day / 7, used));
        }
        used += moved;
        rows.push(row(day + 1, day / 7, used));
    }
    rows
}

#[cfg(test)]
fn percent(model: &UsageModel, of: &str) -> f64 {
    model.percent(&million(of)).unwrap()
}

#[test]
fn each_models_weight_is_fitted_to_how_far_the_plan_moved() {
    // The plan counts Small four times what its list price says beside Big.
    let days = 0..20;
    let moved: Vec<f64> = days.clone().map(|d| [10.0, 4.0][d % 2]).collect();
    let spends: Vec<Spend> = days
        .map(|d| spend(d as i64, ["loom-2-big", "loom-2-small"][d % 2]))
        .collect();

    let model = UsageModel::fit(&LOOM, &readings(&moved), &spends);

    assert_eq!(model.readings, 20);
    let (big, small) = (
        percent(&model, "loom-2-big"),
        percent(&model, "loom-2-small"),
    );
    assert!((big - 10.0).abs() < 0.2, "{big}");
    assert!((small - 4.0).abs() < 0.2, "{small}");
    // The kinds of token keep their list-price ratios: input is a fifth of output.
    let input = Usage {
        model: "loom-2-big".to_owned(),
        input: 1_000_000,
        ..Usage::default()
    };
    assert!((model.percent(&[input]).unwrap() - big / 5.0).abs() < 1e-9);
}

#[test]
fn the_error_is_of_readings_left_out_of_the_fit() {
    // Ten days of the same work moved the plan 5 points each, but the last moved it 15. The two
    // days predicted without that one miss by 0 and 10; the other eight are predicted at 6.25,
    // the mean of seven 5s and the 15, and miss by 1.25 each: 20 points over 10 days and 60 read.
    let mut moved = [5.0; 10];
    moved[9] = 15.0;
    let spends: Vec<Spend> = (0..10).map(|d| spend(d, "loom-2-big")).collect();

    let error = UsageModel::fit(&LOOM, &readings(&moved), &spends)
        .held_out
        .unwrap();

    assert!((error.points - 2.0).abs() < 1e-6, "{error:?}");
    assert!((error.ratio - 1.0 / 3.0).abs() < 1e-6, "{error:?}");
}

#[test]
fn too_few_readings_leave_the_models_their_list_price_ratios() {
    let spends = [spend(0, "loom-2-big"), spend(1, "loom-2-big")];

    let model = UsageModel::fit(&LOOM, &readings(&[8.0, 8.0]), &spends);

    assert_eq!((model.readings, model.held_out), (2, None));
    let (big, small) = (
        percent(&model, "loom-2-big"),
        percent(&model, "loom-2-small"),
    );
    assert!((big - 8.0).abs() < 1e-9, "{big}");
    assert!((small - 0.8).abs() < 1e-9, "{small}");
}

#[test]
fn a_day_nothing_was_spent_in_and_a_reset_are_no_readings() {
    // Day 6 ends the first week and day 7 begins the next: no stretch runs from one to the other.
    let spends: Vec<Spend> = (0..8)
        .filter(|d| *d != 3)
        .map(|d| spend(d, "loom-2-big"))
        .collect();
    let mut rows = readings(&[5.0; 8]);
    assert_eq!(UsageModel::fit(&LOOM, &rows, &spends).readings, 7);

    // The next week's first reading came a day late.
    rows.retain(|r| !(r.seen == 7 * DAY * 1000 && r.used_percent == 0.0));
    assert_eq!(UsageModel::fit(&LOOM, &rows, &spends).readings, 6);
}

#[test]
fn only_the_plans_own_quota_group_is_read() {
    let spends: Vec<Spend> = (0..12).map(|d| spend(d, "loom-2-big")).collect();
    let group = |name: &'static str, moved: &[f64], late: i64| {
        readings(moved).into_iter().map(move |r| HistoryRow {
            group: Some(name.to_owned()),
            seen: r.seen + late,
            ..r
        })
    };
    // Beside the plan's own group the harness once listed another vendor's, which reads on for
    // longest, and one of Loom's own that it listed apart for six days.
    let mut rows: Vec<HistoryRow> = group("Loom Models", &[5.0; 12], 0)
        .chain(group("Other models", &[9.0; 12], 1000))
        .chain(group("Loom 2 Mini", &[1.0; 6], 2000))
        .collect();
    rows.sort_by_key(|r| r.seen);

    let model = UsageModel::fit(&LOOM, &rows, &spends);

    assert_eq!(model.readings, 12);
    let big = percent(&model, "loom-2-big");
    assert!((big - 5.0).abs() < 1e-6, "{big}");
    assert!(model.held_out.unwrap().points < 1e-6);
}

#[test]
fn no_reading_places_no_share() {
    let model = UsageModel::fit(&LOOM, &[], &[spend(0, "loom-2-big")]);
    assert_eq!(model.readings, 0);
    assert_eq!(model.percent(&million("loom-2-big")), None);
}

/// A store with a Loom session on each of `moved`'s days, whose adapter names the model.
#[cfg(test)]
fn store(moved: &[f64]) -> Store {
    Store {
        sessions: (0..)
            .zip(moved)
            .map(|(day, _)| Session {
                id: format!("loom/{day}"),
                kind: "loom".into(),
                model: Some("loom-2-big".into()),
                started: Some(day * DAY + DAY / 2),
                ended: Some(day * DAY + DAY / 2 + 3600),
                output: 1e6,
                ..Session::default()
            })
            .collect(),
        readings: readings(moved),
        ..Store::default()
    }
}

/// What the first day took of each plan, among the known harnesses and Loom.
#[cfg(test)]
fn first_day(store: &Store) -> Vec<Value> {
    let mut harnesses = HARNESSES.to_vec();
    harnesses.push(LOOM);
    Report { store, now_ms: 0 }
        .plan_shares(
            &Window {
                from: 0,
                to: DAY,
                repo: None,
            },
            &harnesses,
        )
        .iter()
        .map(PlanShare::json)
        .collect()
}

#[test]
fn a_new_harness_is_measured_from_its_table_row() {
    let shares = first_day(&store(&[5.0; 12]));

    assert_eq!(shares.len(), 1, "{shares:?}");
    assert_eq!(shares[0]["plan"], "loom");
    assert_eq!(shares[0]["readings"], 12);
    assert_eq!(shares[0]["fitted"], true);
    assert_eq!(shares[0]["models"][0]["model"], "Loom 2 Big");
    let percent = shares[0]["weekPercent"].as_f64().unwrap();
    assert!((percent - 5.0).abs() < 1e-6, "{percent}");
    assert_eq!(shares[0]["money"], Value::Null);
}

#[test]
fn a_plans_price_turns_its_share_into_money() {
    let mut store = store(&[5.0; 12]);
    // A year is 365.25 days, 84 of them twelve weeks: a week costs 36525 / 84 / (365.25 / 84),
    // which is 100, and 5% of it 5.
    store.plans = vec![Plan {
        harness: "loom".into(),
        since: None,
        price: Some(PlanPrice {
            amount: 36525.0 / 84.0,
            currency: "XTS".into(),
        }),
    }];

    let share = &first_day(&store)[0];

    assert_eq!(share["money"]["currency"], "XTS");
    let amount = share["money"]["amount"].as_f64().unwrap();
    assert!((amount - 5.0).abs() < 1e-6, "{amount}");
}

#[test]
fn readings_from_before_the_plan_began_do_not_count() {
    // The old plan was a fifth of the new one.
    let mut store = store(&[25.0, 25.0, 25.0, 5.0, 5.0, 5.0]);
    store.plans = vec![Plan {
        harness: "loom".into(),
        since: Some(3 * DAY * 1000),
        price: None,
    }];

    let share = &first_day(&store)[0];

    assert_eq!(
        (&share["readings"], &share["fitted"]),
        (&json!(3), &json!(false))
    );
    let percent = share["weekPercent"].as_f64().unwrap();
    assert!((percent - 5.0).abs() < 1e-6, "{percent}");
}

#[test]
fn a_review_record_is_weighed_as_the_model_its_event_names() {
    // An event names agy's model as the config does: by its ID, its family or its label, which
    // may leave out the generation, in any case.
    for (named, weighed) in [
        ("gemini-helium-high", "Gemini Helium"),
        ("Gemini Helium (High)", "Gemini Helium"),
        ("gemini-4-hydrogen", "Gemini 4 Hydrogen"),
        ("GEMINI-4-HYDROGEN-HIGH", "Gemini 4 Hydrogen"),
        ("Gemini 4 Hydrogen (High)", "Gemini 4 Hydrogen"),
        ("Gemini Hydrogen (High)", "Gemini 4 Hydrogen"),
        ("Gemini Neon (XHigh)", "Gemini 4 Neon"),
        ("Gemini 3.8 Flash (High)", "Gemini 3.8 Flash"),
        ("gemini-5-hydrogen-high", "Gemini 4 Neon"),
    ] {
        assert_eq!(weighed_as(named), weighed, "{named}");
    }
}

/// The model an agy review's record is weighed as when its event names `model`.
#[cfg(test)]
fn weighed_as(model: &str) -> Value {
    let review = |model: &str| Event {
        ts: DAY / 2,
        kind: "review".into(),
        repo: Some("Shop".into()),
        data: json!({"label": "t1-r1", "model": model}),
    };
    let store = Store {
        sessions: vec![Session {
            id: "agy/1".into(),
            kind: "agy".into(),
            repo: Some("Shop".into()),
            file: "/reviews/Shop/t1-r1.agy.json".into(),
            started: Some(DAY / 2),
            ended: Some(DAY / 2 + 60),
            output: 1e6,
            ..Session::default()
        }],
        // The label ran on agy, then again on Claude, which left agy's record in place.
        events: vec![review(model), review("claude-opus-5-6")],
        ..Store::default()
    };

    first_day(&store)[0]["models"][0]["model"].clone()
}

#[test]
fn a_trials_tickets_are_weighed_in_the_first_unit_all_their_plans_have() {
    let mut store = store(&[5.0; 12]);
    for session in &mut store.sessions {
        session.kind = "subagent".into();
        session.model = Some("claude-opus-5-6".into());
    }
    // agy ran one session, on a plan whose week no reading says anything of.
    store.sessions.push(Session {
        id: "agy/1".into(),
        kind: "agy".into(),
        started: Some(DAY),
        ended: Some(DAY + 60),
        output: 1e6,
        ..Session::default()
    });
    for reading in &mut store.readings {
        reading.harness = "claude".into();
    }
    let always = Window {
        from: 0,
        to: 12 * DAY,
        repo: None,
    };
    let weigh = |store: &Store, tickets: &[Option<Vec<Usage>>]| {
        let shares = Report { store, now_ms: 0 }.plan_shares(&always, &HARNESSES);
        let (unit, costs) = ticket_costs(&shares, tickets);
        let costs = costs.into_iter().map(|cost| cost.map(f64::round));
        (unit, costs.collect::<Vec<_>>())
    };
    let opus = Some(million("claude-opus-5-6"));
    let unknown = [None, Some(million("another-vendors"))];

    // A million of Opus moved the week by 5%.
    let tickets = [vec![opus.clone()], unknown.to_vec()].concat();
    assert_eq!(
        weigh(&store, &tickets),
        (Unit::Week, vec![Some(5.0), None, None])
    );

    // No reading places agy's tokens, so both are weighed at list price: $20 and $15 a million.
    let two = [opus.clone(), Some(million("gemini-4-neon-high"))];
    assert_eq!(
        weigh(&store, &two),
        (Unit::List, vec![Some(20.0), Some(15.0)])
    );

    // A week of the plan costs 100, as above. The other plan is priced in another currency, but no
    // ticket ran on it.
    let plan = |harness: &str, currency: &str| Plan {
        harness: harness.into(),
        since: None,
        price: Some(PlanPrice {
            amount: 36525.0 / 84.0,
            currency: currency.into(),
        }),
    };
    store.plans = vec![plan("claude", "XTS"), plan("agy", "XXX")];
    let money = Unit::Money("XTS".into());
    assert_eq!(weigh(&store, &[opus]), (money, vec![Some(5.0)]));
    store.plans = vec![plan("claude", "XXX"), plan("agy", "XTS")];
    let helium = Some(million("gemini-helium-high"));
    assert_eq!(weigh(&store, &[helium]).0, Unit::List);
}
