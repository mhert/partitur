//! Who may connect to a host: the clients that were paired with it, and whoever knows the code
//! that is offered just now.
//!
//! [`Access`] reads no file: its owner tells it the clients and the offered code, again and again
//! as they are read. Being told the same changes nothing and wakes nobody. The time is a value
//! that the caller passes.
//!
//! A code is valid for ten minutes, and it is spent by the first right proof or by the fifth wrong
//! one. `Access` remembers the guesses of every code that somebody tried, for as long as it lives.
//! A code therefore gets nothing back when it is offered again, as by a file that was read just
//! before the code was spent, also when no code or another one was offered in between. A guess is
//! counted before its proof is looked at.
//!
//! One lock guards all of it, held for no more than a few comparisons and hashes. When a thread
//! panicked while it held the lock, the others go on with what was decided before: each change is
//! whole before anything could panic, so nobody is known who was not, and no spent code is valid
//! again.

use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use thiserror::Error;
use tokio::sync::watch;

use crate::code::{Binding, PairingCode, Proof, Side, proof, proves};
use crate::identity::Certificate;

/// How many proofs may be tried against one code.
const GUESSES: u32 = 5;

/// The most characters of a [`ClientName`].
const MAX_NAME: usize = 64;

/// A text is no [`ClientName`]: it is empty or too long, or holds a character that is not allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a computer's name has 1 to 64 characters and no line break")]
pub struct InvalidName;

/// What a paired client is called: 1 to 64 characters and no space at either end. Reading one cuts
/// such spaces off. None of the characters is a control character, breaks the line or changes the
/// direction of the text: the name comes from another computer, and the line it is printed in must
/// not look like another client's.
///
/// ```
/// use partitur_remote::ClientName;
///
/// let name: ClientName = " my client ".parse()?;
/// assert_eq!(name.to_string(), "my client");
///
/// assert!("two\nlines".parse::<ClientName>().is_err());
/// # Ok::<(), partitur_remote::InvalidName>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClientName(String);

impl ClientName {
    /// This name with `number` after it, for one more client of the same name. The name is cut
    /// where both together would be too long.
    ///
    /// ```
    /// use partitur_remote::ClientName;
    ///
    /// let name: ClientName = "client".parse()?;
    /// assert_eq!(name.numbered(2).to_string(), "client 2");
    /// # Ok::<(), partitur_remote::InvalidName>(())
    /// ```
    #[must_use]
    pub fn numbered(&self, number: u32) -> Self {
        let number = format!(" {number}");
        let room = MAX_NAME.saturating_sub(number.len());
        let name: String = self.0.chars().take(room).collect();
        Self(format!("{}{number}", name.trim_end()))
    }
}

/// What a computer is called whose own name can be none.
impl Default for ClientName {
    fn default() -> Self {
        Self("Partitur".to_owned())
    }
}

impl FromStr for ClientName {
    type Err = InvalidName;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let name = text.trim();
        let fits = (1..=MAX_NAME).contains(&name.chars().count());
        if !fits || name.contains(breaks_the_line) {
            return Err(InvalidName);
        }
        Ok(Self(name.to_owned()))
    }
}

/// Whether `character` is a control character, or one that ends the line or changes the direction
/// of the text without being one.
pub(crate) fn breaks_the_line(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{2028}'
                | '\u{2029}'
                | '\u{61c}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
        )
}

impl fmt::Display for ClientName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&self.0)
    }
}

/// A client that may connect. It is known by its certificate; the name is for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedClient {
    /// What the user calls it.
    pub name: ClientName,
    /// The certificate it was paired with.
    pub certificate: Certificate,
}

/// A code that a client may pair with, and when it ends.
#[derive(Debug, Clone)]
pub struct PairingOffer {
    /// The code.
    pub code: PairingCode,
    /// The moment from which on the code is not valid any more.
    pub until: SystemTime,
}

impl PairingOffer {
    /// How long a code is valid.
    pub const LIFETIME: Duration = Duration::from_mins(10);

    /// The offer of `code` from `now` on.
    #[must_use]
    pub fn starting(code: PairingCode, now: SystemTime) -> Self {
        // A clock so far off that it cannot count ten minutes more gives a code that is over.
        let until = now.checked_add(Self::LIFETIME).unwrap_or(now);
        Self { code, until }
    }

    /// Whether the offer still runs at `now`. One that ends later than a new one would does not:
    /// the clock was set back, and nobody knows how long the code has been valid.
    fn runs_at(&self, now: SystemTime) -> bool {
        self.until
            .duration_since(now)
            .is_ok_and(|left| !left.is_zero() && left <= Self::LIFETIME)
    }
}

/// Who may connect to a host. Clones share it.
#[derive(Debug, Clone)]
pub struct Access(Arc<Shared>);

#[derive(Debug)]
struct Shared {
    state: Mutex<State>,
    changes: watch::Sender<()>,
}

#[derive(Debug)]
struct State {
    clients: Vec<PairedClient>,
    offer: Option<PairingOffer>,
    /// Every code that somebody tried. The user makes each of them by hand, so they stay few.
    tried: Vec<Tried>,
}

/// A code and how many proofs may still be tried against it. It is spent when there are none.
#[derive(Debug)]
struct Tried {
    code: PairingCode,
    guesses_left: u32,
}

impl State {
    fn guesses_left(&self, code: &PairingCode) -> u32 {
        let mut tried = self.tried.iter();
        tried
            .find(|tried| tried.code.is_same(code))
            .map_or(GUESSES, |tried| tried.guesses_left)
    }

    fn set_guesses_left(&mut self, code: &PairingCode, guesses_left: u32) {
        self.tried.retain(|tried| !tried.code.is_same(code));
        self.tried.push(Tried {
            code: code.clone(),
            guesses_left,
        });
    }

    /// The code that is valid at `now`, and how many proofs may still be tried against it.
    fn valid_code(&self, now: SystemTime) -> Option<(PairingCode, u32)> {
        let offer = self.offer.as_ref().filter(|offer| offer.runs_at(now))?;
        let guesses_left = self.guesses_left(&offer.code);
        (guesses_left > 0).then(|| (offer.code.clone(), guesses_left))
    }
}

impl Access {
    /// Lets in `clients`, and offers no code.
    #[must_use]
    pub fn new(clients: Vec<PairedClient>) -> Self {
        Self(Arc::new(Shared {
            state: Mutex::new(State {
                clients,
                offer: None,
                tried: Vec::new(),
            }),
            changes: watch::Sender::new(()),
        }))
    }

    /// The known clients, in no particular order.
    #[must_use]
    pub fn clients(&self) -> Vec<PairedClient> {
        self.state().clients.clone()
    }

    /// Replaces the known clients. The connection of one that is gone ends. The same clients in
    /// another order are no change.
    ///
    /// A list that was read before a client was written, and is set after that client was
    /// [learned](Self::learn), removes the client again. The caller therefore never lets reading
    /// the list and setting it overlap with writing a client and learning it.
    pub fn set_clients(&self, clients: Vec<PairedClient>) {
        self.change_clients(|_| clients);
    }

    /// Adds a client, in place of one with the same certificate. The caller has written it before,
    /// and never lets the two overlap with reading a list for
    /// [`set_clients`](Self::set_clients), which says why.
    pub fn learn(&self, client: PairedClient) {
        self.change_clients(|known| {
            let mut clients = known.to_vec();
            clients.retain(|known| known.certificate != client.certificate);
            clients.push(client);
            clients
        });
    }

    /// Replaces the offered code. One that was spent stays spent, and one that was offered before
    /// keeps its count of wrong proofs.
    pub fn set_offer(&self, offer: Option<PairingOffer>) {
        self.state().offer = offer;
    }

    /// Whether `certificate` is that of a paired client. It says nothing about who shows it: that
    /// the other side has its key is for the TLS handshake to check.
    pub(crate) fn knows(&self, certificate: &Certificate) -> bool {
        let state = self.state();
        let mut clients = state.clients.iter();
        clients.any(|client| client.certificate == *certificate)
    }

    /// Whether a code is valid at `now`, so that a client nobody knows may try to pair.
    pub(crate) fn takes_codes(&self, now: SystemTime) -> bool {
        self.state().valid_code(now).is_some()
    }

    /// Spends the offered code for the client whose `proof` shows that it knows the code, and
    /// gives the host's own proof in return. This makes the client known to nobody: that is
    /// [`learn`](Self::learn).
    ///
    /// # Errors
    ///
    /// Returns [`Refused::NoCode`] when no code is valid at `now`, whatever the proof, and
    /// [`Refused::WrongCode`] when the proof is wrong, which costs the code a guess.
    pub(crate) fn claim(
        &self,
        binding: &Binding,
        proof_of_client: &Proof,
        now: SystemTime,
    ) -> Result<Claimed, Refused> {
        let mut state = self.state();
        let (code, guesses_left) = state.valid_code(now).ok_or(Refused::NoCode)?;
        let guesses_left = guesses_left.saturating_sub(1);
        state.set_guesses_left(&code, guesses_left);
        if proves(&code, Side::Client, binding, proof_of_client) {
            state.set_guesses_left(&code, 0);
            let proof = proof(&code, Side::Host, binding);
            return Ok(Claimed { code, proof });
        }
        let spent = (guesses_left == 0).then_some(code);
        Err(Refused::WrongCode { spent })
    }

    /// Tells of every change of the known clients: one that is gone, and also one that was added
    /// or got another name. It does not say what changed, so whoever waits asks
    /// [`knows`](Self::knows) again. A connection has to take its receiver before it asks for the
    /// first time, or it misses a removal in between. The offered code is no part of this.
    pub(crate) fn changes(&self) -> watch::Receiver<()> {
        self.0.changes.subscribe()
    }

    /// Replaces the clients by what `change` makes of them, and tells it when they differ.
    fn change_clients(&self, change: impl FnOnce(&[PairedClient]) -> Vec<PairedClient>) {
        let mut state = self.state();
        let clients = change(&state.clients);
        if have_the_same(&state.clients, &clients) {
            return;
        }
        state.clients = clients;
        drop(state);
        self.0.changes.send_replace(());
    }

    /// The state, also after a holder panicked: the module doc says why that lets nobody in.
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Whether both lists hold the same clients under the same names, in any order.
fn have_the_same(one: &[PairedClient], other: &[PairedClient]) -> bool {
    one.iter().all(|client| other.contains(client))
        && other.iter().all(|client| one.contains(client))
}

/// What a client gets that proved to know the code.
#[derive(Debug)]
pub(crate) struct Claimed {
    /// The code, which is spent now.
    pub(crate) code: PairingCode,
    /// The host's proof that it knows the code too.
    pub(crate) proof: Proof,
}

/// Why a claim was refused.
#[derive(Debug)]
pub(crate) enum Refused {
    /// No code is valid: none was offered, or it is over or spent.
    NoCode,
    /// The proof is not one for the offered code.
    WrongCode {
        /// The code when this was its last guess.
        spent: Option<PairingCode>,
    },
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Barrier;
    use std::thread;

    use super::*;
    use crate::code::proof;
    use crate::identity::Identity;

    const SECOND: Duration = Duration::from_secs(1);

    fn now() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000)
    }

    fn client(name: &str) -> PairedClient {
        PairedClient {
            name: name.parse().unwrap(),
            certificate: Identity::generate().unwrap().certificate().clone(),
        }
    }

    fn binding() -> Binding {
        Binding {
            exporter: [1; 32],
            client: "02".repeat(32).parse().unwrap(),
            host: "03".repeat(32).parse().unwrap(),
        }
    }

    fn new_code() -> PairingCode {
        PairingCode::generate().unwrap()
    }

    fn offer(code: &PairingCode) -> PairingOffer {
        PairingOffer::starting(code.clone(), now())
    }

    /// A host that knows nobody and offers `code`.
    fn offering(code: &PairingCode) -> Access {
        let access = Access::new(Vec::new());
        access.set_offer(Some(offer(code)));
        access
    }

    /// Claims with the proof of a client that was given `code`.
    fn claim(access: &Access, code: &PairingCode, now: SystemTime) -> Result<Claimed, Refused> {
        access.claim(&binding(), &proof(code, Side::Client, &binding()), now)
    }

    /// Claims with a wrong code, which leaves the offered one some guesses.
    fn guess_wrong(access: &Access) {
        let result = claim(access, &new_code(), now());
        assert!(
            matches!(result, Err(Refused::WrongCode { spent: None })),
            "{result:?}"
        );
    }

    /// Claims with a wrong code, which was the last guess for `code`.
    fn guess_wrong_for_good(access: &Access, code: &PairingCode) {
        let result = claim(access, &new_code(), now());
        assert!(
            matches!(&result, Err(Refused::WrongCode { spent: Some(spent) }) if spent.is_same(code)),
            "{result:?}"
        );
    }

    #[track_caller]
    fn assert_no_code(access: &Access, code: &PairingCode, now: SystemTime) {
        let result = claim(access, code, now);
        assert!(matches!(result, Err(Refused::NoCode)), "{result:?}");
        assert!(!access.takes_codes(now));
    }

    #[test]
    fn a_code_works_once() {
        let code = new_code();
        let access = offering(&code);
        assert!(access.takes_codes(now()));

        let claimed = claim(&access, &code, now()).unwrap();

        assert!(claimed.code.is_same(&code));
        assert!(proves(&code, Side::Host, &binding(), &claimed.proof));
        assert_no_code(&access, &code, now());
        access.set_offer(Some(offer(&code)));
        assert_no_code(&access, &code, now());
    }

    #[test]
    fn a_spent_code_stays_spent_after_others_were_offered() {
        let (first, second) = (new_code(), new_code());
        let access = offering(&first);
        claim(&access, &first, now()).unwrap();
        access.set_offer(None);
        access.set_offer(Some(offer(&second)));
        claim(&access, &second, now()).unwrap();

        for code in [&first, &second] {
            access.set_offer(Some(offer(code)));
            assert_no_code(&access, code, now());
        }
    }

    #[test]
    fn a_claim_leaves_the_code_offered_next() {
        let (first, second) = (new_code(), new_code());
        let access = offering(&first);
        claim(&access, &first, now()).unwrap();

        access.set_offer(Some(offer(&second)));

        assert!(access.takes_codes(now()));
        claim(&access, &second, now()).unwrap();
    }

    #[test]
    fn without_an_offer_there_is_no_code() {
        let code = new_code();
        let access = Access::new(Vec::new());
        assert_no_code(&access, &code, now());

        access.set_offer(Some(offer(&code)));
        access.set_offer(None);

        assert_no_code(&access, &code, now());
    }

    #[test]
    fn a_proof_of_the_host_or_for_another_connection_is_wrong() {
        let code = new_code();
        let access = offering(&code);
        let elsewhere = Binding {
            exporter: [9; 32],
            ..binding()
        };

        for wrong in [
            proof(&code, Side::Host, &binding()),
            proof(&code, Side::Client, &elsewhere),
        ] {
            let result = access.claim(&binding(), &wrong, now());

            assert!(
                matches!(result, Err(Refused::WrongCode { spent: None })),
                "{result:?}"
            );
        }
    }

    #[test]
    fn the_fifth_wrong_proof_spends_the_code() {
        let code = new_code();
        let access = offering(&code);

        for _ in 0..4 {
            guess_wrong(&access);
            assert!(access.takes_codes(now()));
        }
        guess_wrong_for_good(&access, &code);

        assert_no_code(&access, &code, now());
        access.set_offer(Some(offer(&code)));
        assert_no_code(&access, &code, now());
    }

    #[test]
    fn the_right_proof_may_be_the_fifth() {
        let code = new_code();
        let access = offering(&code);
        for _ in 0..4 {
            guess_wrong(&access);
        }

        claim(&access, &code, now()).unwrap();
    }

    #[test]
    fn a_code_offered_again_keeps_its_wrong_proofs() {
        let code = new_code();
        let access = offering(&code);
        for _ in 0..3 {
            guess_wrong(&access);
        }

        access.set_offer(Some(offer(&code)));
        guess_wrong(&access);
        // Neither an offer that could not be read for a moment nor another one in between helps.
        access.set_offer(None);
        access.set_offer(Some(offer(&new_code())));
        guess_wrong(&access);
        access.set_offer(Some(offer(&code)));

        guess_wrong_for_good(&access, &code);
    }

    #[test]
    fn a_new_code_has_all_its_guesses() {
        let access = offering(&new_code());
        for _ in 0..3 {
            guess_wrong(&access);
        }

        let code = new_code();
        access.set_offer(Some(offer(&code)));

        for _ in 0..4 {
            guess_wrong(&access);
        }
        guess_wrong_for_good(&access, &code);
    }

    #[test]
    fn a_code_ends_after_ten_minutes() {
        let code = new_code();
        let access = offering(&code);
        let end = now() + Duration::from_secs(600);

        assert_no_code(&access, &code, end);
        assert_no_code(&access, &code, end + SECOND);
        // The clock was set back: the end is further away than it was at the start.
        assert_no_code(&access, &code, now() - SECOND);

        assert!(access.takes_codes(now()));
        assert!(access.takes_codes(end - SECOND));
        claim(&access, &code, end - SECOND).unwrap();
    }

    #[test]
    fn a_code_that_would_outlive_the_clock_is_not_valid() {
        let mut last = SystemTime::UNIX_EPOCH;
        for bit in (0..63).rev() {
            let later = last.checked_add(Duration::from_secs(1 << bit));
            last = later.unwrap_or(last);
        }
        let access = Access::new(Vec::new());

        access.set_offer(Some(PairingOffer::starting(new_code(), last)));

        assert!(!access.takes_codes(last));
    }

    #[test]
    fn a_code_is_claimed_by_one_of_many_at_once() {
        const MANY: usize = 4;
        let code = new_code();
        let access = offering(&code);
        let start = Barrier::new(MANY);

        let claimed = thread::scope(|scope| {
            let threads: Vec<_> = (0..MANY)
                .map(|_| {
                    let access = access.clone();
                    let (start, code) = (&start, &code);
                    scope.spawn(move || {
                        start.wait();
                        claim(&access, code, now()).is_ok()
                    })
                })
                .collect();
            let results = threads.into_iter().map(|thread| thread.join().unwrap());
            results.filter(|&claimed| claimed).count()
        });

        assert_eq!(claimed, 1);
    }

    #[test]
    fn a_removed_client_is_not_known() {
        let (kept, removed) = (client("kept"), client("removed"));
        let access = Access::new(vec![kept.clone(), removed.clone()]);
        let changes = access.changes();
        assert!(access.knows(&kept.certificate));
        assert!(access.knows(&removed.certificate));

        access.set_clients(vec![kept.clone()]);

        assert!(access.knows(&kept.certificate));
        assert!(!access.knows(&removed.certificate));
        assert_eq!(access.clients(), [kept]);
        assert!(changes.has_changed().unwrap());
    }

    #[test]
    fn a_stranger_is_not_known() {
        let access = Access::new(vec![client("client")]);

        // A name is no proof of anything.
        assert!(!access.knows(&client("client").certificate));
        assert!(!Access::new(Vec::new()).knows(&client("client").certificate));
    }

    #[test]
    fn the_same_clients_are_no_change() {
        let (one, two) = (client("one"), client("two"));
        let access = Access::new(vec![one.clone(), two.clone()]);
        let changes = access.changes();

        access.set_clients(vec![one.clone(), two.clone()]);
        // A folder lists its files in any order.
        access.set_clients(vec![two.clone(), one.clone()]);
        access.learn(one.clone());
        access.set_offer(Some(offer(&new_code())));

        assert!(!changes.has_changed().unwrap());
        assert!(access.knows(&one.certificate) && access.knows(&two.certificate));
    }

    #[test]
    fn an_added_and_a_renamed_client_are_told() {
        let (one, two) = (client("one"), client("two"));
        let access = Access::new(vec![one.clone()]);
        let mut changes = access.changes();

        access.set_clients(vec![one.clone(), two.clone()]);
        assert!(changes.has_changed().unwrap());
        assert!(access.knows(&two.certificate));

        changes.mark_unchanged();
        let renamed = PairedClient {
            name: "work".parse().unwrap(),
            ..one
        };
        access.set_clients(vec![renamed, two]);
        assert!(changes.has_changed().unwrap());
    }

    #[test]
    fn a_learned_client_is_known_once() {
        let (one, two) = (client("one"), client("two"));
        let access = Access::new(vec![one.clone()]);
        let mut changes = access.changes();

        access.learn(two.clone());
        assert!(access.knows(&one.certificate) && access.knows(&two.certificate));
        assert!(changes.has_changed().unwrap());

        let renamed = PairedClient {
            name: "work".parse().unwrap(),
            ..one
        };
        access.learn(renamed.clone());

        // Only a list with each of the two once, under its last name, is no change.
        changes.mark_unchanged();
        access.set_clients(vec![two, renamed]);
        assert!(!changes.has_changed().unwrap());
    }

    #[test]
    fn clones_share_who_may_connect() {
        let access = Access::new(Vec::new());
        let client = client("client");

        access.clone().learn(client.clone());

        assert!(access.knows(&client.certificate));
    }

    #[test]
    fn a_poisoned_lock_lets_in_whom_it_did_before() {
        let (known, code) = (client("known"), new_code());
        let access = offering(&code);
        access.learn(known.clone());
        claim(&access, &code, now()).unwrap();

        let poisoner = access.clone();
        let holder = thread::spawn(move || {
            let _state = poisoner.0.state.lock().unwrap();
            // Unlike `panic!`, this prints nothing.
            std::panic::resume_unwind(Box::new(()));
        });
        assert!(holder.join().is_err());
        assert!(access.0.state.is_poisoned());

        assert!(access.knows(&known.certificate));
        assert!(!access.knows(&client("stranger").certificate));
        assert_no_code(&access, &code, now());
        access.set_clients(Vec::new());
        assert!(!access.knows(&known.certificate));
    }

    #[test]
    fn who_may_connect_does_not_show_a_code() {
        let code = new_code();
        let access = offering(&code);
        guess_wrong(&access);

        let shown = format!("{access:?} {access:#?} {:?}", offer(&code));

        assert!(shown.contains("PairingCode"), "{shown}");
        let grouped = code.to_string();
        for text in [&grouped, &grouped.replace('-', "")] {
            assert!(!shown.contains(text.as_str()), "{shown}");
        }
    }

    #[test]
    fn a_name_is_short_and_plain() {
        let longest = "ä".repeat(64);
        for (text, name) in [
            ("client", "client"),
            ("  my client \n", "my client"),
            ("x", "x"),
            (longest.as_str(), longest.as_str()),
        ] {
            assert_eq!(text.parse::<ClientName>().unwrap().to_string(), name);
        }

        let default = ClientName::default();
        assert_eq!(default.to_string().parse(), Ok(default));

        let too_long = "x".repeat(65);
        for text in ["", "   ", &too_long, "one\ntwo", "red\u{1b}[31m", "nul\0"] {
            assert_eq!(text.parse::<ClientName>(), Err(InvalidName), "{text:?}");
        }
        assert_eq!(
            InvalidName.to_string(),
            "a computer's name has 1 to 64 characters and no line break"
        );
    }

    #[test]
    fn a_name_with_its_number_stays_a_name() {
        let longest = "ä".repeat(64);
        let cut = "x".repeat(61);
        for (name, number, numbered) in [
            ("client", 2, "client 2".to_owned()),
            ("client 2", 13, "client 2 13".to_owned()),
            (&longest, 2, format!("{} 2", "ä".repeat(62))),
            (&longest, 10, format!("{} 10", "ä".repeat(61))),
            // The cut leaves a space at the end, which goes too.
            (&format!("{cut} yz"), 2, format!("{cut} 2")),
        ] {
            let name: ClientName = name.parse().unwrap();

            assert_eq!(name.numbered(number), numbered.parse().unwrap());
        }
    }

    #[test]
    fn a_name_neither_breaks_its_line_nor_turns_it_round() {
        let marks = "\u{2028}\u{2029}\u{61c}\u{200e}\u{200f}\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\
                     \u{2066}\u{2067}\u{2068}\u{2069}";
        for mark in marks.chars() {
            let text = format!("my{mark}client");

            assert_eq!(text.parse::<ClientName>(), Err(InvalidName), "{text:?}");
        }
        // Their neighbours are allowed: some languages need the joiners in a name.
        for text in [
            "a\u{200c}b",
            "a\u{200d}b",
            "a\u{202f}b",
            "a\u{2065}b",
            "a\u{206a}b",
        ] {
            assert_eq!(text.parse::<ClientName>().unwrap().to_string(), text);
        }
    }
}
