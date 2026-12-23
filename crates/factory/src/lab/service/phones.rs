//! The daemon's watch over phones (#55): a phone is prepped when adb's stream first shows it as
//! `device` and after every replug, every free phone is probed every `readinessCheckSec` (two
//! minutes unless set, #72; a leased one is its holder's and isn't), and its readiness is kept
//! in the store. Each change of it posts one desktop notification saying what to do: one per
//! change of a phone, told by its serial and named the same way each time, and an offline that its unplug soon follows is said as the unplug alone (#63). One
//! thread decides it all, so the store's rows and the notifications follow the stream's order, and
//! `devlab check` is answered on it too. It waits on no phone: each look at one runs on a thread of
//! its own, so the phones are looked at side by side and one that hangs holds up no other.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use factory_adapters::adb::AdbCli;
use factory_adapters::desktop::{NotifySend, PostError};
use factory_adapters::usb::Sysfs;
use factory_core::lab::config::MachineConfig;
use factory_core::lab::devices::{Attached, prep_command};
use factory_core::lab::events as event;
use factory_core::lab::ready::{
    EpochMs, Known, Look, Notice, Probe, Readiness, after, judge, look_command, notice, phone_name,
    refresh_again, unplugged,
};
use factory_core::lab::usb::{HiddenPhone, hidden_phones, vendor_name};

use super::super::check::PhoneCheck;
use super::super::readiness::{self, ReadyRow};
use super::super::{context, events, store};
use super::{Answer, Lab, Mark, failed, now_ms};
use crate::lock;
use crate::paths::{drop_grace, hang_after, head_start, offline_fold};

/// How many times as long as the look beside it a healthy phone's may take on a loaded machine.
const SLOWER: u32 = 3;
/// How old a probe `devlab check` answers from may be.
const FRESH_MS: i64 = 10_000;
/// How long a grant waits for the watcher to bring the phones' readiness up to date.
const REFRESH_TIMEOUT: Duration = Duration::from_secs(10);
/// How long `devlab check` waits for the watcher's answer.
const CHECK_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the watcher waits for a look a `devlab check` wants, which then says the phone is
/// offline: less than the 10 s its caller waits for the daemon's answer.
const CHECK_LOOKS: Duration = Duration::from_secs(8);

/// The phones with USB debugging off at the watcher's last sweep of the USB bus that could read
/// it, and when it was made, in ms since the epoch; and why the last sweep could not read the
/// bus, while it can't: the phones are then the last ones read, which may be out of date.
#[derive(Default)]
pub(super) struct Hidden {
    pub at: i64,
    pub phones: Vec<HiddenPhone>,
    pub error: Option<String>,
}

/// What the watcher thread is asked to do.
pub enum Job {
    /// adb's stream showed this list, and which attachment of each device it shows
    /// ([`super::DeviceList::since`]).
    Frame(Vec<Attached>, BTreeMap<String, i64>),
    /// adb's stream ended: whatever it shows next, the phones on it may have been plugged in
    /// again meanwhile.
    StreamEnded,
    /// `devlab check`: the phones named (every phone when none), answered on the sender; with
    /// `fresh`, each phone adb can use is probed now, whatever its last probe found.
    Check(Vec<String>, bool, mpsc::Sender<Vec<PhoneCheck>>),
    /// A grant: bring these phones' readiness up to date, then answer on the sender.
    /// It is wanted by the instant given, and no look starts after it.
    Refresh(Freshen, Instant, mpsc::Sender<()>),
    /// Look number so-and-so at this phone ended: what its shell printed, none when adb failed.
    Looked(String, u64, Option<String>),
}

/// The phones a grant wants looked at.
pub struct Freshen {
    pub serials: Vec<String>,
    /// One ready phone is enough, and `serials` are in the order of their turns: the grant waits
    /// only for the looks at those before the first ready one, and for each no longer than
    /// [`Watcher::due`] says.
    pub any: bool,
}

impl Lab {
    /// Starts the watcher thread, once, and the device tracker: phones are readied as they are
    /// plugged in, before any call needs the list.
    pub fn watch_phones(self: &Arc<Self>) {
        let (tx, rx) = mpsc::channel();
        let (lab, jobs) = (Arc::clone(self), tx.clone());
        let spawned = std::thread::Builder::new()
            .name("lab-phones".to_owned())
            .spawn(move || {
                Watcher {
                    lab,
                    jobs,
                    looks: HashMap::new(),
                    looked: 0,
                    hung: HashSet::new(),
                    took: HashMap::new(),
                    asks: Vec::new(),
                    desktop: NotifySend,
                    usb: Sysfs::from_env(),
                    following: false,
                    shown: Vec::new(),
                    lost: Vec::new(),
                    since: BTreeMap::new(),
                    said_missing: false,
                    doubted: HashSet::new(),
                    said: HashMap::new(),
                    models: HashMap::new(),
                    held: HashMap::new(),
                }
                .run(&rx);
            });
        if spawned.is_ok() && self.phones.set(tx).is_ok() {
            self.track();
        }
    }

    /// The phones adb doesn't list that the USB bus shows (#73), as the watcher last found them;
    /// those `listed`, the list the caller shows beside them, are left out, so that no phone is
    /// said to be missing from a list that has it. Reads what is kept: it spawns nothing and
    /// reads no sysfs.
    pub(super) fn hidden_phones(&self, listed: &[Attached]) -> Vec<HiddenPhone> {
        lock(&self.hidden)
            .phones
            .iter()
            .filter(|h| !listed.iter().any(|a| a.serial == h.serial))
            .cloned()
            .collect()
    }

    /// While the USB bus can't be read, when the watcher last read it: the phones said hidden
    /// are the ones found then. None while it reads.
    pub(super) fn usb_unread_since(&self) -> Option<i64> {
        let hidden = lock(&self.hidden);
        hidden.error.as_ref().map(|_| hidden.at)
    }

    /// Tells the watcher what adb's stream showed; called before the list is told to anyone
    /// else, so anything that saw the list is answered after the watcher has it.
    pub(super) fn saw_phones(&self, list: &[Attached], since: &BTreeMap<String, i64>) {
        if let Some(tx) = self.phones.get() {
            let _ = tx.send(Job::Frame(list.to_vec(), since.clone()));
        }
    }

    /// Tells the watcher adb's stream ended, before the next one shows a list.
    pub(super) fn phone_stream_ended(&self) {
        if let Some(tx) = self.phones.get() {
            let _ = tx.send(Job::StreamEnded);
        }
    }

    /// The phones `serials` names, every attached phone when none, as `devlab check` says them.
    pub(super) fn check_phones(&self, serials: Vec<String>) -> Answer<Vec<PhoneCheck>> {
        self.ask_watcher(serials, false)
    }

    /// Every attached phone, each probed now: what `devlab status` shows of them (#57).
    pub(super) fn probe_phones(&self) -> Answer<Vec<PhoneCheck>> {
        self.ask_watcher(Vec::new(), true)
    }

    fn ask_watcher(&self, serials: Vec<String>, fresh: bool) -> Answer<Vec<PhoneCheck>> {
        let (reply, answer) = mpsc::channel();
        let tx = self
            .phones
            .get()
            .ok_or_else(|| failed(&"no phone watcher runs in this daemon"))?;
        tx.send(Job::Check(serials, fresh, reply))
            .map_err(|_| failed(&"the phone watcher stopped"))?;
        answer
            .recv_timeout(CHECK_TIMEOUT)
            .map_err(|e| failed(&format!("the phone watcher did not answer: {e}")))
    }

    /// Has the watcher bring the readiness of the phones `wanted` names up to date for a grant: a
    /// probe that found the phone ready is kept while it is at most 8 s old ([`refresh_again`]),
    /// any other is made again. The grant then reads the store. It waits until `by` at most,
    /// and never more than 10 s: a watcher that is gone or slow leaves the rows as they are,
    /// which the grant trusts only while they are fresh.
    pub(super) fn refresh_phones(&self, wanted: Freshen, by: Instant) {
        let (reply, answer) = mpsc::channel();
        let Some(tx) = self.phones.get() else {
            return;
        };
        let within = by.saturating_duration_since(Instant::now());
        if tx.send(Job::Refresh(wanted, by, reply)).is_ok() {
            let _ = answer.recv_timeout(within.min(REFRESH_TIMEOUT));
        }
    }
}

/// A look at a phone that runs on a thread of its own.
struct Running {
    /// Its number: an earlier one's answer is about the phone before its last plug-in.
    id: u64,
    phone: Attached,
    mark: Option<Mark>,
    /// When it began, in ms since the epoch and on the monotonic clock.
    at: i64,
    begun: Instant,
    /// The phone was just plugged in: this look also prepped it.
    plugged: bool,
    /// The longest look another phone answered while this one ran: more on a loaded machine.
    pace: Duration,
    /// The phone's look before this one hung, and it has not answered since.
    hung_before: bool,
    /// It has run for [`Running::patience`]: no grant waits for the phone any longer, nor takes it
    /// before it answers again.
    overdue: bool,
}

impl Running {
    /// How long it may run before it counts as hanging: [`hang_after`], and longer while the
    /// machine is so loaded that the looks beside it are slow too.
    fn patience(&self) -> Duration {
        if self.hung_before {
            return hang_after();
        }
        hang_after().max(self.pace * SLOWER)
    }
}

/// A caller the watcher answers once the looks it wants have ended.
struct Asked {
    at: Instant,
    /// When it is answered whatever still runs.
    by: Instant,
    /// The phones whose look it waits for.
    waits: Vec<String>,
    what: Wanted,
}

enum Wanted {
    /// A grant, told only that the rows are up to date; `ready`, its phones that are ready so
    /// far, and how long the look that found each took; `any` and `turns` as in [`Freshen`].
    Refresh {
        reply: mpsc::Sender<()>,
        any: bool,
        turns: Vec<String>,
        ready: HashMap<String, Duration>,
    },
    /// `devlab check` of these phones; `found`, what is known of each so far (none: it did not
    /// answer). With `fresh`, only a look begun after the call counts.
    Check {
        serials: Vec<String>,
        fresh: bool,
        found: HashMap<String, Option<ReadyRow>>,
        reply: mpsc::Sender<Vec<PhoneCheck>>,
    },
}

struct Watcher {
    lab: Arc<Lab>,
    /// The watcher's own queue, on which each look's thread says it ended.
    jobs: mpsc::Sender<Job>,
    /// The look that runs of each phone, by serial: one at a time.
    looks: HashMap<String, Running>,
    /// How many looks have begun.
    looked: u64,
    /// The phones whose last look was overdue and that have not answered since.
    hung: HashSet<String>,
    /// How long the last look that each phone answered took: more on a loaded machine.
    took: HashMap<String, Duration>,
    asks: Vec<Asked>,
    desktop: NotifySend,
    /// The USB bus, swept for phones adb doesn't list.
    usb: Sysfs,
    /// Whether adb's stream follows a list now: false before the first and after one ends, when
    /// what adb lists is not known and no phone can be said to be missing from it.
    following: bool,
    /// The phones the last list showed.
    shown: Vec<Attached>,
    /// The phones the last list before adb's stream ended showed, until the next list comes.
    lost: Vec<Attached>,
    /// Which attachment of each device the last list shows.
    since: BTreeMap<String, i64>,
    /// Whether the log already said notify-send is missing.
    said_missing: bool,
    /// The phones whose last probe got no answer.
    doubted: HashSet<String>,
    /// What was last said of each phone, by serial: no change is said twice.
    said: HashMap<String, Said>,
    /// Each phone's model, by serial, as adb last named it: an offline phone's line names none.
    models: HashMap<String, String>,
    /// The offlines and unplugs held back, by serial: each, its notice and when it is said.
    held: HashMap<String, (Said, Notice, Instant)>,
}

/// What a notification said of a phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Said {
    Is(Readiness),
    Unplugged,
}

/// The machine config now; its defaults when it can't be read (the CLI says why).
fn config() -> MachineConfig {
    context::machine_config().unwrap_or_default()
}

impl Watcher {
    fn run(&mut self, jobs: &mpsc::Receiver<Job>) {
        let mut next = Instant::now() + config().readiness_every();
        loop {
            // What is due goes first, however many jobs wait: a stream of them that never lets
            // up holds back no re-check and no offline.
            self.say_held();
            if Instant::now() >= next {
                self.recheck();
                next = Instant::now() + config().readiness_every();
            }
            self.note_overdue();
            self.answer_asks();
            let until = self
                .held
                .values()
                .map(|(_, _, at)| *at)
                .chain(self.asks.iter().map(|ask| self.due(ask)))
                .chain(
                    self.looks
                        .values()
                        .filter(|look| !look.overdue)
                        .map(|look| look.begun + look.patience()),
                )
                .fold(next, Instant::min);
            match jobs.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Job::Frame(list, since)) => {
                    self.since = since;
                    self.following = true;
                    self.frame(list);
                    self.sweep_usb();
                    // A request waiting for a phone looks again, and does once more when each
                    // new phone's look ends.
                    self.lab.notify_waiters();
                }
                // The next list's phones are all new to it: each free one is prepped and probed
                // again, and the ones it showed are kept to tell a leased phone that stayed.
                Ok(Job::StreamEnded) => {
                    let shown = std::mem::take(&mut self.shown);
                    if !shown.is_empty() {
                        self.lost = shown;
                    }
                    self.since.clear();
                    self.following = false;
                }
                Ok(Job::Check(serials, fresh, reply)) => self.check(serials, fresh, reply),
                Ok(Job::Refresh(wanted, by, reply)) => self.refresh(&wanted, by, reply),
                Ok(Job::Looked(serial, id, out)) => self.look_ended(&serial, id, out.as_deref()),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// Looks at each free phone adb can use. A leased phone is its holder's, whose run the
    /// watcher leaves alone: no re-check looks at it while a lease holds it (#72); only a replug
    /// readies it again, as any phone is (#55). Whether one does is read right before each look.
    fn recheck(&mut self) {
        // One reserved since adb's last list is let go first, and probed by no round (#212).
        self.lab.let_go_of_reserved();
        let reserved = context::reserved_devices();
        self.shown.retain(|a| !reserved.contains(&a.serial));
        for phone in self.shown.clone() {
            if phone.state == "device" && self.free(&phone.serial) {
                self.look(&phone);
            }
        }
        self.sweep_usb();
    }

    /// Looks at the USB bus for a phone with USB debugging off (#73): a device of a known
    /// Android vendor whose serial adb doesn't list. It reads sysfs and spawns nothing. While
    /// adb's stream follows no list, what adb lists is not known: no phone is newly said to be
    /// missing from it, and the ones already said are kept only while the bus still shows them.
    ///
    /// A bus that can't be read changes no phone: the last ones found stand, and the error says
    /// they may be out of date, until a sweep reads the bus again.
    fn sweep_usb(&mut self) {
        let on_bus = match self.usb.devices() {
            // A reserved device is no phone of the lab's, whatever adb lists of it (#212).
            Ok(on_bus) => {
                let reserved = context::reserved_devices();
                on_bus
                    .into_iter()
                    .filter(|d| !reserved.contains(&d.serial))
                    .collect::<Vec<_>>()
            }
            Err(why) => {
                lock(&self.lab.hidden).error = Some(why);
                return;
            }
        };
        if !self.following {
            let mut hidden = lock(&self.lab.hidden);
            hidden.error = None;
            // Still the same device: its serial and a vendor of the same maker.
            hidden.phones.retain(|h| {
                on_bus
                    .iter()
                    .any(|d| d.serial == h.serial && vendor_name(&d.vendor) == Some(h.vendor))
            });
            return;
        }
        let listed: Vec<&str> = self
            .shown
            .iter()
            .chain(&self.lost)
            .map(|a| a.serial.as_str())
            .collect();
        let found = hidden_phones(&on_bus, &listed);
        let mut hidden = lock(&self.lab.hidden);
        *hidden = Hidden {
            at: now_ms(),
            phones: found,
            error: None,
        };
    }

    /// Whether no lease holds phone `serial`. A store that can't be read leaves it unknown,
    /// which is not free: the phone may be someone's.
    fn free(&self, serial: &str) -> bool {
        self.lab
            .read(store::taken)
            .is_ok_and(|taken| !taken.iter().any(|s| s == serial))
    }

    /// A new list: unplugged phones are forgotten, each phone that has just become `device`
    /// is prepped and probed (a leased one only when it was replugged), and one adb can't use
    /// is kept as adb says it is.
    fn frame(&mut self, list: Vec<Attached>) {
        let phones: Vec<Attached> = list.into_iter().filter(|a| a.kind == "phone").collect();
        let rows = self.lab.write(|c, _| readiness::all(c)).unwrap_or_default();
        // An offline phone's line names no model: the one adb, or its row, named before stays.
        for r in rows.iter().filter(|r| !r.model.is_empty()) {
            self.models
                .entry(r.serial.clone())
                .or_insert_with(|| r.model.clone());
        }
        for gone in rows
            .iter()
            .filter(|r| !phones.iter().any(|p| p.serial == r.serial))
        {
            let holder = self.lab.write(|c, _| {
                let holder = readiness::holder(c, &gone.serial)?;
                readiness::drop_row(c, &gone.serial)?;
                lock(&self.lab.marks).remove(&gone.serial);
                Ok(holder)
            });
            // Named as it was while attached: the list it was on is still the one shown.
            let name = self.name_of(&gone.serial);
            self.forget_look(&gone.serial, None);
            let said = unplugged(&name, holder.ok().flatten().as_deref());
            self.say(&gone.serial, Said::Unplugged, said);
        }
        for p in phones.iter().filter(|p| !p.model.is_empty()) {
            self.models.insert(p.serial.clone(), p.model.clone());
        }
        let before = std::mem::replace(&mut self.shown, phones.clone());
        let lost = std::mem::take(&mut self.lost);
        self.doubted.clear();
        for phone in &phones {
            let was = before.iter().find(|b| b.serial == phone.serial);
            if was.is_some_and(|b| b.state == phone.state) {
                continue;
            }
            if phone.state == "device" {
                // Replugged: missing from the list before, and from the one before adb's
                // stream ended. Anything else is adb's own transition (offline or unauthorized
                // to device, or its stream coming back): a free phone is readied again, a
                // leased one is left to its holder, unprepped and unprobed.
                // Its reverses went with its connection either way: a lease's are mapped again.
                let replugged = was.is_none() && !lost.iter().any(|l| l.serial == phone.serial);
                if !self.free(&phone.serial) {
                    self.lab.restore_reverses(&phone.serial);
                    if !replugged {
                        continue;
                    }
                }
                let cfg = config();
                let prep = prep_command(cfg.prep_stay_awake, cfg.prep_animations_off);
                self.begin_look(phone, Some(&prep));
            } else {
                let row = self.record_unusable(phone);
                self.forget_look(&phone.serial, row);
            }
        }
    }

    /// Of a probe of phone `serial` that begins now: its [`Mark`], of the attachment the last
    /// list shows.
    fn mark(&self, serial: &str) -> Option<Mark> {
        self.since
            .get(serial)
            .map(|&attachment| Mark::new(attachment))
    }

    /// The name notifications give phone `serial`: its model, with the last 4 of its serial once
    /// another phone of the same model has been plugged in while this daemon runs, so that a
    /// phone keeps its name as its twin comes and goes; its serial while no model is known.
    fn name_of(&self, serial: &str) -> String {
        let model = self.models.get(serial).map_or("", String::as_str);
        let shared = !model.is_empty()
            && self
                .models
                .iter()
                .any(|(other, m)| other != serial && m == model);
        phone_name(model, serial, shared)
    }

    /// Says `n`: phone `serial` is now `what`, unless that was the last thing said of it. An
    /// offline or an unplug is held back for [`drop_grace`], an offline for [`offline_fold`] at least:
    /// what follows within it is said in its place, so a loose cable that drops the phone for a
    /// few seconds says nothing.
    fn say(&mut self, serial: &str, what: Said, n: Notice) {
        let hold = match what {
            Said::Is(Readiness::Offline) => drop_grace().max(offline_fold()),
            Said::Unplugged => drop_grace(),
            Said::Is(_) => {
                self.held.remove(serial);
                self.post_new(serial, what, &n);
                return;
            }
        };
        if self.held.get(serial).is_none_or(|(held, ..)| *held != what) {
            self.held
                .insert(serial.to_owned(), (what, n, Instant::now() + hold));
        }
    }

    /// Posts `n`, that phone `serial` is now `what`, unless that was the last thing said of it.
    fn post_new(&mut self, serial: &str, what: Said, n: &Notice) {
        if self.said.insert(serial.to_owned(), what) != Some(what) {
            self.post(n);
        }
    }

    /// Says each offline and unplug whose time held back is up.
    fn say_held(&mut self) {
        let now = Instant::now();
        let due: Vec<String> = self
            .held
            .iter()
            .filter(|(_, (_, _, at))| *at <= now)
            .map(|(serial, _)| serial.clone())
            .collect();
        for serial in due {
            if let Some((what, n, _)) = self.held.remove(&serial) {
                self.post_new(&serial, what, &n);
            }
        }
    }

    /// Looks at `phone`, unless a look at it runs already.
    fn look(&mut self, phone: &Attached) {
        if !self.looks.contains_key(&phone.serial) {
            self.begin_look(phone, None);
        }
    }

    /// Looks at `phone` on a thread of its own, once `prep` ran on it, if given. The answer comes
    /// as a [`Job::Looked`]; that of a look at it that runs already no longer counts.
    fn begin_look(&mut self, phone: &Attached, prep: Option<&str>) {
        self.looked += 1;
        let id = self.looked;
        // A look is as old as its start: one begun before the phone was plugged in again is
        // not about it.
        let look = Running {
            id,
            phone: phone.clone(),
            mark: self.mark(&phone.serial),
            at: now_ms(),
            begun: Instant::now(),
            plugged: prep.is_some(),
            pace: Duration::ZERO,
            hung_before: self.hung.contains(&phone.serial),
            overdue: false,
        };
        self.looks.insert(phone.serial.clone(), look);
        let line = match prep {
            Some(prep) => format!("{prep}; {}", look_command()),
            None => look_command(),
        };
        let (jobs, serial) = (self.jobs.clone(), phone.serial.clone());
        let cleanups = Arc::clone(&self.lab.cleanups);
        let spawned = std::thread::Builder::new()
            .name("lab-look".to_owned())
            .spawn(move || {
                cleanups.wait_for(&serial);
                let out = AdbCli.shell(&serial, &line);
                let _ = jobs.send(Job::Looked(serial, id, out));
            });
        if spawned.is_err() {
            let _ = self.jobs.send(Job::Looked(phone.serial.clone(), id, None));
        }
    }

    /// Look `id` at phone `serial` ended with `out`: records what it found, and tells those who
    /// waited for it.
    fn look_ended(&mut self, serial: &str, id: u64, out: Option<&str>) {
        if self.looks.get(serial).is_none_or(|look| look.id != id) {
            return;
        }
        let Some(look) = self.looks.remove(serial) else {
            return;
        };
        if out.is_some() {
            let took = look.begun.elapsed();
            self.took.insert(serial.to_owned(), took);
            for beside in self.looks.values_mut() {
                beside.pace = beside.pace.max(took);
            }
            // Before a waiting request looks again: one of those may not hang after all.
            self.note_overdue();
        }
        let row = self.read_look(&look, out);
        // A request waiting for a phone looks again, now that its look is written.
        let back = out.is_some() && self.hung.remove(serial);
        if look.plugged || back {
            self.lab.notify_waiters();
        }
        self.tell(serial, Some(&look), row.as_ref());
    }

    /// Records what `look`, whose shell printed `out`, found. None: the phone did not answer.
    fn read_look(&mut self, look: &Running, out: Option<&str>) -> Option<ReadyRow> {
        let phone = &look.phone;
        let found = Look::read(&phone.state, out);
        let readiness = judge(&found.probe);
        // A phone that stops answering is most often one being unplugged, which the next list
        // tells: only a second look in a row with no answer, at a phone adb still lists, finds
        // it offline.
        if readiness == Readiness::Offline
            && (!self.still_listed(&phone.serial) || self.doubted.insert(phone.serial.clone()))
        {
            return None;
        }
        self.doubted.remove(&phone.serial);
        let warning = (readiness == Readiness::Ready)
            .then(|| found.warning())
            .flatten();
        let mark = look.mark.clone().map(|mark| Mark {
            look: Some(found),
            ..mark
        });
        self.record(phone, readiness, warning, look.at, mark)
    }

    /// Phone `serial` is one no look can be made at now: the look at it that runs, if any, counts
    /// no more, and those who waited for it are told `row`.
    fn forget_look(&mut self, serial: &str, row: Option<ReadyRow>) {
        self.looks.remove(serial);
        self.hung.remove(serial);
        self.tell(serial, None, row.as_ref());
    }

    /// Marks each look that has run for [`Running::patience`]: no grant takes the phone until it
    /// answers. Takes the mark off one that has longer since a slow look beside it ended, and has
    /// the waiting requests look again: one of them may wait for that phone.
    fn note_overdue(&mut self) {
        let mut back = false;
        for (serial, look) in &mut self.looks {
            let overdue = look.begun.elapsed() >= look.patience();
            if overdue == look.overdue {
                continue;
            }
            look.overdue = overdue;
            if overdue {
                self.hung.insert(serial.clone());
            } else {
                self.hung.remove(serial);
                back = true;
            }
            if let Some(mark) = lock(&self.lab.marks).get_mut(serial) {
                mark.overdue = overdue;
            }
        }
        if back {
            self.lab.notify_waiters();
        }
    }

    /// Tells each caller that waits for phone `serial` what became of its look: `row`, none when
    /// it did not answer, found by `look`, none when it was given up. One that needs a later look
    /// has it begun, and waits on.
    fn tell(&mut self, serial: &str, look: Option<&Running>, row: Option<&ReadyRow>) {
        let mut again = false;
        let now = Instant::now();
        // None once adb's stream ended: no look at it begins before the next list.
        let shown = self.shown.iter().find(|p| p.serial == serial).cloned();
        let ready = row.is_some_and(|r| r.known.readiness == Readiness::Ready);
        let took = self.took.get(serial).copied().unwrap_or_default();
        // A ready look that took so long that a grant would soon find it too old.
        let lapsing = ready && self.free(serial) && {
            let age = self.kept(serial, true).map_or(i64::MAX, |(_, age)| age);
            refresh_again(Readiness::Ready, age)
        };
        for ask in &mut self.asks {
            if !ask.waits.iter().any(|s| s == serial) {
                continue;
            }
            let wants_later = match &ask.what {
                Wanted::Refresh { .. } => lapsing,
                Wanted::Check { fresh, .. } => {
                    *fresh && look.is_some_and(|look| look.begun < ask.at && !look.overdue)
                }
            };
            if wants_later && shown.is_some() && now < ask.by {
                again = true;
                continue;
            }
            ask.waits.retain(|s| s != serial);
            match &mut ask.what {
                Wanted::Refresh { ready: found, .. } => {
                    if ready {
                        found.insert(serial.to_owned(), took);
                    }
                }
                Wanted::Check { found, .. } => {
                    found.insert(serial.to_owned(), row.cloned());
                }
            }
        }
        if again && let Some(phone) = shown {
            self.look(&phone);
        }
    }

    /// When `ask` is answered whatever still runs. A grant that one ready phone will do for waits on
    /// for the phones whose turn comes before that one's, each until its look has run
    /// [`SLOWER`] times as long as the ready phone's, or any that ended beside it, and
    /// [`head_start`] at least: a loaded machine slows them all, so a slow phone keeps its turn, and
    /// one that hangs soon loses it.
    fn due(&self, ask: &Asked) -> Instant {
        let Wanted::Refresh {
            any: true,
            turns,
            ready,
            ..
        } = &ask.what
        else {
            return ask.by;
        };
        let Some(took) = ready.values().max() else {
            return ask.by;
        };
        turns
            .iter()
            .take_while(|serial| !ready.contains_key(*serial))
            .filter(|serial| ask.waits.contains(serial) && !self.hung.contains(*serial))
            .filter_map(|serial| self.looks.get(serial))
            .map(|look| look.begun + head_start().max(look.pace.max(*took) * SLOWER))
            .max()
            .map_or(ask.at, |turns_end| turns_end.min(ask.by))
    }

    /// Answers each caller whose looks have all ended, or whose time is up. A grant that has a
    /// ready phone waits for none that hangs, and one that has none waits until each is overdue.
    fn answer_asks(&mut self) {
        let now = Instant::now();
        let asks = std::mem::take(&mut self.asks);
        for ask in asks {
            let hangs = |serial: &String| {
                let overdue = self.looks.get(serial).is_none_or(|look| look.overdue);
                let served =
                    matches!(&ask.what, Wanted::Refresh { ready, .. } if !ready.is_empty());
                overdue || (served && self.hung.contains(serial))
            };
            let over = match &ask.what {
                Wanted::Refresh { .. } => ask.waits.iter().all(hangs),
                Wanted::Check { .. } => ask.waits.is_empty(),
            };
            if !over && now < self.due(&ask) {
                self.asks.push(ask);
                continue;
            }
            match ask.what {
                Wanted::Refresh { reply, .. } => {
                    let _ = reply.send(());
                }
                Wanted::Check {
                    serials,
                    mut found,
                    reply,
                    ..
                } => {
                    let checks = serials.into_iter().map(|serial| {
                        let row = found.remove(&serial);
                        self.checked(serial, row.flatten())
                    });
                    let _ = reply.send(checks.collect());
                }
            }
        }
    }

    /// What `devlab check` says of phone `serial`, found as `row` says (none: no answer).
    fn checked(&self, serial: String, row: Option<ReadyRow>) -> PhoneCheck {
        let shown = self.shown.iter().find(|p| p.serial == serial);
        match row {
            Some(row) => PhoneCheck {
                serial,
                model: row.model,
                readiness: Some(row.known.readiness),
                warning: row.warning,
                probed_ms: Some(row.probed_ms.0),
                secure_lock: None,
            },
            None => PhoneCheck {
                serial,
                model: shown.map(|p| p.model.clone()).unwrap_or_default(),
                readiness: shown.map(|_| Readiness::Offline),
                warning: None,
                probed_ms: None,
                secure_lock: None,
            },
        }
    }

    /// Whether adb's latest list still shows `serial` as `device`.
    fn still_listed(&self, serial: &str) -> bool {
        self.lab
            .attached
            .borrow()
            .shown
            .as_ref()
            .is_some_and(|list| {
                list.iter()
                    .any(|a| a.serial == serial && a.state == "device")
            })
    }

    /// Keeps `phone`'s readiness, found by a probe begun at `at` (ms since the epoch, as
    /// shown) and `mark`, and says the notification a change of it earns.
    fn record(
        &mut self,
        phone: &Attached,
        readiness: Readiness,
        warning: Option<&str>,
        at: i64,
        mark: Option<Mark>,
    ) -> Option<ReadyRow> {
        let name = self.name_of(&phone.serial);
        let written = self.lab.write(|c, _| {
            let kept = readiness::get(c, &phone.serial)?;
            let before: Option<Known> = kept.as_ref().map(|r| r.known);
            // An offline phone's line names no model: its row keeps the one it had.
            let model = match kept {
                Some(r) if phone.model.is_empty() => r.model,
                _ => phone.model.clone(),
            };
            let row = ReadyRow {
                serial: phone.serial.clone(),
                model,
                known: after(before, readiness),
                warning: warning.map(str::to_owned),
                probed_ms: EpochMs(at),
            };
            readiness::put(c, &row)?;
            let leased = store::taken(c)?.contains(&phone.serial);
            let mut marks = lock(&self.lab.marks);
            match mark.clone() {
                Some(mark) => {
                    // One made while a lease held the phone, or begun before it did, does not
                    // say what the lease left.
                    let used = if leased {
                        Some(Instant::now())
                    } else {
                        let used = marks.get(&phone.serial).and_then(|last| last.used);
                        used.filter(|used| *used >= mark.at)
                    };
                    marks.insert(phone.serial.clone(), Mark { used, ..mark })
                }
                None => marks.remove(&phone.serial),
            };
            drop(marks);
            let said = notice(&name, before, readiness);
            let was = before.map(|k| k.readiness);
            let changed = was != Some(readiness);
            if changed {
                // Notified: the change earns a notification and notifications are on.
                let notified = said.is_some() && config().notify;
                let fields = event::readiness(&row.model, &phone.serial, was, readiness, notified);
                events::queue(c, "lab-readiness", &fields)?;
            }
            Ok((row, said, changed))
        });
        let (row, said, changed) = written.ok()?;
        if let Some(said) = said {
            self.say(&phone.serial, Said::Is(readiness), said);
        }
        if changed {
            // A request waiting for a phone looks again.
            self.lab.notify_waiters();
        }
        Some(row)
    }

    /// Logs `n`, and posts it when the machine config has notifications on.
    fn post(&mut self, n: &Notice) {
        let body = if n.body.is_empty() {
            String::new()
        } else {
            format!(" - {}", n.body)
        };
        eprintln!("factory: lab: {}{body}", n.summary);
        if !config().notify {
            return;
        }
        match self
            .desktop
            .post("devlab", n.urgency.word(), &n.summary, &n.body)
        {
            Ok(()) => {}
            Err(PostError::Missing) => {
                if !self.said_missing {
                    eprintln!(
                        "factory: lab: notify-send not found: no desktop notifications until it is installed"
                    );
                    self.said_missing = true;
                }
            }
            Err(PostError::Failed(e)) => eprintln!("factory: lab: {e}"),
        }
    }

    /// Has `ask` told of each of `phones`: at once when its row is one `stale` (its readiness and
    /// its age in ms) does not say to make again, or when adb can't use it; else once a look ends.
    fn ask(&mut self, mut ask: Asked, phones: &[Attached], stale: impl Fn(Readiness, i64) -> bool) {
        let to_grant = matches!(ask.what, Wanted::Refresh { .. });
        for phone in phones {
            let kept = self
                .kept(&phone.serial, to_grant)
                .filter(|(r, age)| !stale(r.known.readiness, *age))
                .map(|(r, _)| r);
            let row = match kept {
                Some(row) => Some(row),
                None if phone.state == "device" => {
                    self.look(phone);
                    ask.waits.push(phone.serial.clone());
                    continue;
                }
                None => self.record_unusable(phone),
            };
            match &mut ask.what {
                Wanted::Refresh { ready, .. } => {
                    if row.is_some_and(|r| r.known.readiness == Readiness::Ready) {
                        let took = self.took.get(&phone.serial).copied();
                        ready.insert(phone.serial.clone(), took.unwrap_or_default());
                    }
                }
                Wanted::Check { found, .. } => {
                    found.insert(phone.serial.clone(), row);
                }
            }
        }
        self.asks.push(ask);
    }

    /// Records `phone`, which adb lists but can't use, as adb says it is.
    fn record_unusable(&mut self, phone: &Attached) -> Option<ReadyRow> {
        let mark = self.mark(&phone.serial);
        self.record(phone, judge(&unprobed(phone)), None, now_ms(), mark)
    }

    /// Phone `serial`'s row, and how many ms ago its probe began on the monotonic clock; as old
    /// as can be when that probe was of an earlier attachment of it, or of none known, or, to a
    /// grant, when a lease has held the phone since.
    fn kept(&self, serial: &str, to_grant: bool) -> Option<(ReadyRow, i64)> {
        let attachment = self.since.get(serial).copied();
        let (row, mark) = self
            .lab
            .write(|c, _| {
                let mark = lock(&self.lab.marks).get(serial).cloned();
                Ok(readiness::get(c, serial)?.map(|row| (row, mark)))
            })
            .ok()
            .flatten()?;
        let age = mark
            .filter(|m| Some(m.attachment) == attachment)
            .filter(|m| !to_grant || m.used.is_none())
            .map_or(i64::MAX, |m| m.age_ms(Instant::now()));
        Some((row, age))
    }

    /// Brings the rows of `wanted` up to date for a grant that reads them right after, by `by` and
    /// within [REFRESH_TIMEOUT]. A phone leased meanwhile is its holder's, and left alone.
    fn refresh(&mut self, wanted: &Freshen, by: Instant, reply: mpsc::Sender<()>) {
        let now = Instant::now();
        if now >= by {
            let _ = reply.send(());
            return;
        }
        let phones: Vec<Attached> = self
            .shown
            .iter()
            .filter(|p| wanted.serials.contains(&p.serial) && self.free(&p.serial))
            .cloned()
            .collect();
        let ask = Asked {
            at: now,
            by: by.min(now + REFRESH_TIMEOUT),
            waits: Vec::new(),
            what: Wanted::Refresh {
                reply,
                any: wanted.any,
                turns: wanted.serials.clone(),
                ready: HashMap::new(),
            },
        };
        self.ask(ask, &phones, refresh_again);
    }

    /// `devlab check`: each phone from a look at most [`FRESH_MS`] old, made again when it is
    /// older, or with `fresh` always.
    fn check(&mut self, serials: Vec<String>, fresh: bool, reply: mpsc::Sender<Vec<PhoneCheck>>) {
        let serials = if serials.is_empty() {
            self.shown.iter().map(|p| p.serial.clone()).collect()
        } else {
            serials
        };
        let phones: Vec<Attached> = self
            .shown
            .iter()
            .filter(|p| serials.contains(&p.serial))
            .cloned()
            .collect();
        let now = Instant::now();
        let ask = Asked {
            at: now,
            by: now + CHECK_LOOKS,
            waits: Vec::new(),
            what: Wanted::Check {
                serials,
                fresh,
                found: HashMap::new(),
                reply,
            },
        };
        self.ask(ask, &phones, |_, age| fresh || age > FRESH_MS);
    }
}

/// A phone adb lists but can't use: its state alone says what it is.
fn unprobed(phone: &Attached) -> Probe {
    Probe {
        state: phone.state.clone(),
        stay_on: None,
        battery: None,
        power: None,
        lock: None,
    }
}
