//! The report's costs as a share of each plan's week, and as money once the config prices the
//! plan.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::prices::{HARNESSES, Harness, Price, Usage};
use super::report::{Report, Session, Window, cell, label_of, usage};
use super::review::Reviewer;
use super::share::{FEWEST, HeldOut, Spend, UsageModel};

/// How many weeks of a plan a month's price pays for: a year's 365.25 days over 12 months.
const WEEKS_A_MONTH: f64 = 365.25 / 12.0 / 7.0;

/// What the config says of one harness's plan.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub harness: String,
    /// When the plan began, in unix milliseconds: earlier readings were of another allowance.
    pub since: Option<i64>,
    pub price: Option<PlanPrice>,
}

/// What a plan costs a month.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanPrice {
    pub amount: f64,
    pub currency: String,
}

/// What a window's sessions took of one plan.
#[derive(Clone, Debug)]
pub struct PlanShare {
    harness: Harness,
    pub model: UsageModel,
    price: Option<PlanPrice>,
    pub models: Vec<ModelShare>,
}

/// One model's part of a [`PlanShare`].
#[derive(Clone, Debug)]
pub struct ModelShare {
    price: Price,
    /// The percent of a week a million tokens of each kind takes: input, cache reads, 5-minute
    /// and 1-hour cache writes, output. None before the first reading.
    weights: Option<[f64; 5]>,
    /// The percent of a week the window's sessions took.
    pub percent: Option<f64>,
}

impl PlanShare {
    /// The percent of a week all the window's sessions took.
    pub fn percent(&self) -> Option<f64> {
        self.models.iter().map(|m| m.percent).sum()
    }

    /// What `percent` of a week costs, in the plan's currency.
    fn money(&self, percent: Option<f64>) -> Option<(f64, &str)> {
        let price = self.price.as_ref()?;
        let week = price.amount / WEEKS_A_MONTH;
        Some((percent? / 100.0 * week, &price.currency))
    }

    pub fn json(&self) -> Value {
        let money = |percent| {
            self.money(percent)
                .map(|(amount, currency)| json!({"amount": amount, "currency": currency}))
        };
        let models: Vec<Value> = self
            .models
            .iter()
            .map(|m| {
                let weights = m.weights.map(|[input, read, w5m, w1h, output]| {
                    json!({"input": input, "cacheRead": read, "cacheWrite5m": w5m,
                           "cacheWrite1h": w1h, "output": output})
                });
                json!({"model": m.price.name, "percentPerMillion": weights,
                       "weekPercent": m.percent, "money": money(m.percent)})
            })
            .collect();
        json!({
            "plan": self.harness.name,
            "weekPercent": self.percent(),
            "money": money(self.percent()),
            "readings": self.model.readings,
            "fitted": self.model.held_out.is_some(),
            "heldOutError": self.model.held_out.map(|e| json!({"points": e.points, "ratio": e.ratio})),
            "listPrices": {"readOn": self.harness.read_on, "source": self.harness.source},
            "models": models,
        })
    }
}

/// What a trial's tickets are weighed in, one unit for all of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unit {
    /// Money in this currency, once the config prices every plan they ran on in it.
    Money(String),
    /// The percent of a plan's week.
    Week,
    /// Dollars at list price, while a plan has no reading to place its tokens by.
    List,
}

impl Unit {
    pub fn show(&self, amount: f64) -> String {
        match self {
            Unit::Money(currency) => format!("{amount:.2} {currency}"),
            Unit::Week => format!("{amount:.2}% of a week"),
            Unit::List => format!("${amount:.2} at list price"),
        }
    }
}

/// What each ticket's usage cost, by its plans' `shares`, in the first unit that all of them have.
/// None for a ticket whose usage is not known, or names a model no harness sells.
pub fn ticket_costs(
    shares: &[PlanShare],
    tickets: &[Option<Vec<Usage>>],
) -> (Unit, Vec<Option<f64>>) {
    let sold = |u: &Usage| HARNESSES.iter().find(|harness| harness.sells(&u.model));
    let spent =
        |u: &&Usage| u.input + u.cache_read + u.cache_write_5m + u.cache_write_1h + u.output > 0;
    let known: Vec<Option<Vec<(&Harness, &Usage)>>> = tickets
        .iter()
        .map(|usage| {
            let of = usage.as_ref()?.iter().filter(spent);
            of.map(|u| Some((sold(u)?, u))).collect()
        })
        .collect();
    let ran_on = |s: &&PlanShare| {
        let mut on = known.iter().flatten().flatten();
        on.any(|(harness, _)| harness.name == s.harness.name)
    };
    let currency = shares
        .iter()
        .filter(ran_on)
        .find_map(|s| Some(&s.price.as_ref()?.currency));
    let units = [
        currency.map(|currency| Unit::Money(currency.clone())),
        Some(Unit::Week),
    ];
    for unit in units.into_iter().flatten() {
        let cost = |(harness, u): &(&Harness, &Usage)| {
            let share = shares.iter().find(|s| s.harness.name == harness.name)?;
            let percent = share.model.percent(std::slice::from_ref(*u))?;
            match &unit {
                Unit::Money(currency) => share
                    .money(Some(percent))
                    .filter(|(_, own)| own == currency)
                    .map(|(amount, _)| amount),
                _ => Some(percent),
            }
        };
        let costs: Option<Vec<Option<f64>>> = known
            .iter()
            .map(|of| match of {
                Some(of) => of.iter().map(cost).sum::<Option<f64>>().map(Some),
                None => Some(None),
            })
            .collect();
        if let Some(costs) = costs {
            return (unit, costs);
        }
    }
    let list =
        |(harness, u): &(&Harness, &Usage)| harness.prices[harness.entry(&u.model).0].cost(u);
    let costs = known
        .iter()
        .map(|of| Some(of.as_ref()?.iter().map(list).sum()))
        .collect();
    (Unit::List, costs)
}

/// The model a review's record was made by, from the review's event: Codex's and agy's records
/// name none. A label run again wrote its record anew, so the last event counts.
struct ReviewModels<'a>(HashMap<(Option<&'a str>, String), Vec<&'a str>>);

impl<'a> ReviewModels<'a> {
    fn of(report: &'a Report) -> ReviewModels<'a> {
        let mut models: HashMap<_, Vec<&str>> = HashMap::new();
        for e in report.measured_events().filter(|e| e.kind == "review") {
            if let Some(model) = e.data.get("model").and_then(Value::as_str) {
                let review = (e.repo.as_deref(), label_of(e));
                models.entry(review).or_default().push(model);
            }
        }
        ReviewModels(models)
    }

    /// The model of `harness` that ran session `s`; none when no event of the review names one.
    fn model(&self, harness: &Harness, s: &Session) -> Option<&'a str> {
        let file = s.file.rsplit('/').next().unwrap_or(&s.file);
        let label = [Reviewer::Agy, Reviewer::Codex]
            .iter()
            .find_map(|r| file.strip_suffix(r.suffix()))?;
        let ran = self.0.get(&(s.repo.as_deref(), label.to_owned()))?;
        ran.iter().rev().copied().find(|m| harness.sells(m))
    }
}

impl Report<'_> {
    /// What the window's sessions took of the plan of each of `harnesses` that ran one. The
    /// weights come from all the store holds, whatever the window and its repo.
    pub fn plan_shares(&self, w: &Window, harnesses: &[Harness]) -> Vec<PlanShare> {
        let review_models = ReviewModels::of(self);
        let inside = self.sessions_in(w);
        harnesses
            .iter()
            .filter_map(|harness| {
                let usage_of = |s: &Session| {
                    let mut usage = usage(s);
                    for u in usage.iter_mut().filter(|u| u.model.is_empty()) {
                        let model = review_models.model(harness, s);
                        model.unwrap_or_default().clone_into(&mut u.model);
                    }
                    usage
                };
                let spent: Vec<Usage> = inside
                    .iter()
                    .filter(|s| harness.kinds.contains(&s.kind.as_str()))
                    .flat_map(|s| usage_of(s))
                    .collect();
                if spent.is_empty() {
                    return None;
                }
                let plan = self.store.plans.iter().find(|p| p.harness == harness.name);
                let since = plan.and_then(|p| p.since).unwrap_or(i64::MIN);
                let first = self.store.readings.partition_point(|r| r.seen < since);
                let spends: Vec<Spend> = self
                    .store
                    .sessions
                    .iter()
                    .filter(|s| harness.kinds.contains(&s.kind.as_str()))
                    .filter_map(|s| {
                        let ended = s.ended.or(s.started)?;
                        Some(Spend {
                            from: s.started.unwrap_or(ended) * 1000,
                            to: ended * 1000,
                            usage: usage_of(s),
                        })
                    })
                    .collect();
                let model = UsageModel::fit(harness, &self.store.readings[first..], &spends);
                Some(PlanShare {
                    harness: *harness,
                    price: plan.and_then(|p| p.price.clone()),
                    models: model_shares(harness, &model, &spent),
                    model,
                })
            })
            .collect()
    }

    /// The scorecard's section of [`Report::plan_shares`].
    pub(super) fn plan_split(&self, w: &Window, harnesses: &[Harness]) -> Vec<String> {
        let shares = self.plan_shares(w, harnesses);
        if shares.is_empty() {
            return Vec::new();
        }
        let priced = shares.iter().any(|s| s.price.is_some());
        let row = |cells: Vec<String>, money: String| {
            let money = if priced {
                format!(" {money} |")
            } else {
                String::new()
            };
            format!("| {} |{money}", cells.join(" | "))
        };
        let header = |names: &[&str]| {
            let columns = names.len() + usize::from(priced);
            [
                row(
                    names.iter().map(|n| (*n).to_owned()).collect(),
                    "money".into(),
                ),
                format!("|{}", "---|".repeat(columns)),
            ]
        };
        let percent = |x: Option<f64>| x.map_or_else(|| "–".to_owned(), |x| format!("{x:.1}%"));
        let money = |share: &PlanShare, x: Option<f64>| {
            share.money(x).map_or_else(
                || "–".to_owned(),
                |(amount, currency)| format!("{amount:.2} {}", cell(currency)),
            )
        };
        let mut out = vec![
            "## Cost as a share of the plan".to_owned(),
            String::new(),
            format!(
                "What the window's tokens take of one week of their plan. A plan's weights are fitted to its weekly usage readings, 12 hours or more apart, once there are {FEWEST}; the error is how far they miss readings left out of the fit."
            ),
            String::new(),
        ];
        out.extend(header(&[
            "plan",
            "weeks' share",
            "readings",
            "error",
            "weights",
        ]));
        for s in &shares {
            let (error, weights) = match s.model.held_out {
                Some(HeldOut { points, ratio }) => (
                    format!("{:.0}% ({points:.1} points)", ratio * 100.0),
                    "fitted per model".to_owned(),
                ),
                None => (
                    "–".to_owned(),
                    format!(
                        "too few readings: list-price ratios of {} ({})",
                        s.harness.read_on, s.harness.source
                    ),
                ),
            };
            out.push(row(
                vec![
                    s.harness.name.to_owned(),
                    percent(s.percent()),
                    s.model.readings.to_string(),
                    error,
                    weights,
                ],
                money(s, s.percent()),
            ));
        }
        out.push(String::new());
        out.push("Per million tokens, as a share of the week, or at list price where no reading can place it:".to_owned());
        out.push(String::new());
        out.extend(header(&[
            "model",
            "input",
            "cache read",
            "cache write, 5 min",
            "cache write, 1 h",
            "output",
            "weeks' share",
        ]));
        for (s, m) in shares
            .iter()
            .flat_map(|s| s.models.iter().map(move |m| (s, m)))
        {
            let mut cells = vec![m.price.name.to_owned()];
            cells.extend(match m.weights {
                Some(weights) => weights.map(|x| format!("{x:.4}%")),
                None => per_million(&m.price).map(|x| format!("${x}")),
            });
            cells.push(percent(m.percent));
            out.push(row(cells, money(s, m.percent)));
        }
        out.push(String::new());
        out
    }
}

/// The list price of a million tokens of each kind, as [`ModelShare`] orders them.
fn per_million(p: &Price) -> [f64; 5] {
    [
        p.input,
        p.cache_read,
        p.cache_write_5m,
        p.cache_write_1h,
        p.output,
    ]
}

/// `spent` by the entry of the prices it counts as, in their order.
fn model_shares(harness: &Harness, model: &UsageModel, spent: &[Usage]) -> Vec<ModelShare> {
    harness
        .prices
        .iter()
        .enumerate()
        .filter_map(|(at, price)| {
            let used: Vec<Usage> = spent
                .iter()
                .filter(|u| harness.entry(&u.model).0 == at)
                .cloned()
                .collect();
            (!used.is_empty()).then(|| ModelShare {
                price: *price,
                weights: model
                    .scale(at)
                    .map(|scale| per_million(price).map(|dollars| dollars * scale)),
                percent: model.percent(&used),
            })
        })
        .collect()
}
