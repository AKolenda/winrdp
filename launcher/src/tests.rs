// SPDX-License-Identifier: AGPL-3.0-only
//! The launcher's behaviour, checked through the window it draws. Each test drives the
//! real view in iced's headless simulator (clicks, typing, Enter), hands the messages
//! that produces to [`App::update`] as the runtime would, and reads the outcome back
//! from the redrawn view. What a widget does not report to the simulator (check marks,
//! radio buttons, switches) is read from the app's state instead.
//!
//! The backend is [`Demo`]: computers live in memory and sessions are records whose
//! events each test reports itself, so nothing touches the disk, the network or GNOME.
//!
//! `cargo test -p winrdp-next -- --ignored screenshots` redraws the published screenshots.
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::LazyLock;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::task::{Context, Poll, Wake, Waker};

use iced::futures::StreamExt;
use iced::keyboard::{self, Key, Modifiers, key::Named};
use iced::theme::Base as _;
use iced::widget::Id;
use iced::{Event, Point, Rectangle, Settings, Size, mouse, window};
use iced_test::Simulator;
use iced_test::selector::{Candidate, Target};
use iced_test::simulator::{click, press_key, release_key};

use crate::app::{
    App, COMPUTER_BOX, ComputerForm, Dialog, FILTER, FORM_NAME, FORM_USERNAME, Message, PASSWORD, Page, WINDOW_SIZE,
    looks_like_address, relative_date,
};
use crate::backend::{Backend, CredentialFuture, Credentials, Demo, Ended, Live, Report, Status, Transport};
use crate::library::{Layout, Library, Preferences, Profile, format_iso, parse_iso};
use crate::{style, view};

const REFUSED: &str = "The user name or password is incorrect.";

struct ReadyWake(AtomicBool);
impl Wake for ReadyWake {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::Relaxed);
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// `App::update` sets its toast timers up with tokio, which the iced runtime provides
/// around every update in the real window.
static TOKIO: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("a tokio runtime")
});

/// Failures a test can inject without changing the in-memory library.
#[derive(Default)]
struct BackendErrors {
    save_profile: Option<String>,
    delete_profile: Option<String>,
    save_preferences: Option<String>,
    save_password: Option<String>,
    forget_password: Option<String>,
    pending_password:
        Option<iced::futures::channel::oneshot::Receiver<Result<Option<zeroize::Zeroizing<String>>, String>>>,
    pending_presence: Option<iced::futures::channel::oneshot::Receiver<Result<bool, String>>>,
}

/// The in-memory backend, shared so a test can read what the app saved, launched and
/// killed, and queue what the session processes report next.
struct Shared {
    demo: Rc<RefCell<Demo>>,
    errors: Rc<RefCell<BackendErrors>>,
}
impl Backend for Shared {
    fn load(&mut self) -> Result<Library, String> {
        self.demo.borrow_mut().load()
    }
    fn record_connection(&mut self, account: &Credentials) -> Result<Library, String> {
        self.demo.borrow_mut().record_connection(account)
    }
    fn save_profile(&mut self, profile: Profile) -> Result<(Library, String), String> {
        if let Some(error) = &self.errors.borrow().save_profile {
            return Err(error.clone());
        }
        self.demo.borrow_mut().save_profile(profile)
    }
    fn delete_profile(&mut self, id: &str) -> Result<Library, String> {
        if let Some(error) = &self.errors.borrow().delete_profile {
            return Err(error.clone());
        }
        self.demo.borrow_mut().delete_profile(id)
    }
    fn save_preferences(&mut self, preferences: Preferences) -> Result<Library, String> {
        if let Some(error) = &self.errors.borrow().save_preferences {
            return Err(error.clone());
        }
        self.demo.borrow_mut().save_preferences(preferences)
    }
    fn launch(
        &mut self,
        profile: &Profile,
        password: &str,
        fullscreen: bool,
        audio: &crate::audio::Settings,
    ) -> Result<String, String> {
        self.demo.borrow_mut().launch(profile, password, fullscreen, audio)
    }
    fn poll(&mut self) -> Status {
        self.demo.borrow_mut().poll()
    }
    fn disconnect(&mut self, session: &str) {
        self.demo.borrow_mut().disconnect(session);
    }
    fn disconnect_all(&mut self) {
        self.demo.borrow_mut().disconnect_all();
    }
    fn saved_password(&mut self, credentials: &Credentials) -> CredentialFuture<Option<zeroize::Zeroizing<String>>> {
        if let Some(pending) = self.errors.borrow_mut().pending_password.take() {
            return Box::pin(async move { pending.await.map_err(|error| error.to_string())? });
        }
        self.demo.borrow_mut().saved_password(credentials)
    }
    fn has_saved_password(&mut self, credentials: &Credentials) -> CredentialFuture<bool> {
        if let Some(pending) = self.errors.borrow_mut().pending_presence.take() {
            return Box::pin(async move { pending.await.map_err(|error| error.to_string())? });
        }
        self.demo.borrow_mut().has_saved_password(credentials)
    }
    fn save_password(&mut self, profile: &Profile, password: &str) -> CredentialFuture<()> {
        if let Some(error) = &self.errors.borrow().save_password {
            return Box::pin(std::future::ready(Err(error.clone())));
        }
        self.demo.borrow_mut().save_password(profile, password)
    }
    fn forget_password(&mut self, credentials: &Credentials) -> CredentialFuture<()> {
        if let Some(error) = &self.errors.borrow().forget_password {
            return Box::pin(std::future::ready(Err(error.clone())));
        }
        self.demo.borrow_mut().forget_password(credentials)
    }
}

/// The launcher window over a [`Demo`] backend, at its native size.
struct Launcher {
    app: App,
    demo: Rc<RefCell<Demo>>,
    backend_errors: Rc<RefCell<BackendErrors>>,
    _tokio: tokio::runtime::EnterGuard<'static>,
}

impl Launcher {
    fn open(demo: Demo) -> Self {
        let tokio = TOKIO.enter();
        let demo = Rc::new(RefCell::new(demo));
        let backend_errors = Rc::new(RefCell::new(BackendErrors::default()));
        let (app, error) = App::new(Box::new(Shared {
            demo: Rc::clone(&demo),
            errors: Rc::clone(&backend_errors),
        }));
        assert_eq!(error, None);
        Self {
            app,
            demo,
            backend_errors,
            _tokio: tokio,
        }
    }
    /// The simple window with the two computers the web launcher's checks used.
    fn simple() -> Self {
        Self::open(two_computers())
    }
    fn browse() -> Self {
        let mut launcher = Self::simple();
        let _ = launcher.click("Browse");
        launcher
    }

    // ---------- driving the window ----------

    /// The current view in a simulator, drawn with the window's font settings (`main.rs`).
    fn ui(&self) -> Simulator<'_, Message> {
        let settings = Settings {
            default_font: style::ui_font(),
            default_text_size: 13.into(),
            ..Settings::default()
        };
        Simulator::with_size(settings, WINDOW_SIZE, view::view(&self.app))
    }
    /// Runs one interaction against the current view, then applies the messages it
    /// produced. Immediate in-memory keyring replies run; focus moves, timers, window
    /// changes and host commands do not. Fields are clicked before typing.
    fn act(&mut self, interact: impl FnOnce(&mut Simulator<'_, Message>)) -> Vec<Message> {
        let messages: Vec<Message> = {
            let mut ui = self.ui();
            interact(&mut ui);
            ui.into_messages().collect()
        };
        for message in &messages {
            self.update(message.clone());
        }
        messages
    }
    fn update(&mut self, message: Message) {
        let credentials = matches!(
            message,
            Message::ConnectChosen
                | Message::Activate(_)
                | Message::FilterSubmit
                | Message::RowPressed(_)
                | Message::Edit(_)
                | Message::EditChosen
                | Message::FormAddress(_)
                | Message::FormUsername(_)
                | Message::FormSave
                | Message::FormForgetPassword
                | Message::PasswordSubmit
                | Message::ConfirmYes
                | Message::Tick
        );
        let task = self.app.update(message);
        if credentials {
            self.finish_credentials(task);
        }
    }
    /// Poll only ready replies; delayed requests remain controllable by their tests.
    fn finish_credentials(&mut self, task: iced::Task<Message>) {
        let Some(mut stream) = iced_test::runtime::task::into_stream(task) else {
            return;
        };
        let wake = Arc::new(ReadyWake(AtomicBool::new(false)));
        let waker = Waker::from(Arc::clone(&wake));
        let mut context = Context::from_waker(&waker);
        loop {
            wake.0.store(false, Ordering::Relaxed);
            let action = match stream.poll_next_unpin(&mut context) {
                Poll::Ready(Some(action)) => action,
                Poll::Pending if wake.0.load(Ordering::Relaxed) => continue,
                _ => break,
            };
            if let iced_test::runtime::Action::Output(message) = action
                && matches!(
                    message,
                    Message::PasswordLoaded { .. }
                        | Message::PasswordPresence { .. }
                        | Message::PasswordStored { .. }
                        | Message::PasswordForgotten { .. }
                )
            {
                let next = self.app.update(message);
                self.finish_credentials(next);
            }
        }
    }
    /// Clicks the topmost widget that reads `text`: a dialog's button rather than the
    /// window's button of the same name beneath it.
    fn click(&mut self, text: &str) -> Vec<Message> {
        self.click_at(text, |bounds| bounds.center())
    }
    /// Clicks relative to the topmost text reading `text`.
    fn click_at(&mut self, text: &str, spot: impl FnOnce(Rectangle) -> Point) -> Vec<Message> {
        self.act(|ui| {
            let bounds = topmost(ui, text).unwrap_or_else(|| panic!("nothing on screen reads {text:?}"));
            press(ui, spot(bounds));
        })
    }
    /// Settings' switches draw no text of their own; each sits right of its label.
    fn click_switch(&mut self, label: &str) {
        let messages = self.click_at(label, |label| {
            Point::new(label.x + label.width + 10.0, label.center_y())
        });
        assert!(!messages.is_empty(), "no switch right of {label:?}");
    }
    /// The close button in the top-right corner of the window's own title bar.
    fn close_window(&mut self) {
        let width = WINDOW_SIZE.width;
        let messages = self.act(|ui| press(ui, Point::new(width - 22.0, 20.0)));
        assert!(
            messages.iter().any(|m| matches!(m, Message::CloseRequested)),
            "the title bar's close button is expected in the top-right corner"
        );
    }
    /// Replaces the text of a field, as selecting all and typing does.
    fn type_into(&mut self, field: &'static str, text: &str) {
        let _ = self.act(|ui| {
            focus(ui, field);
            replace(ui, text);
        });
    }
    /// Types into a field and presses Enter there.
    fn enter(&mut self, field: &'static str, text: &str) {
        let _ = self.act(|ui| {
            focus(ui, field);
            replace(ui, text);
            let _ = ui.tap_key(Named::Enter);
        });
    }
    /// A key pressed anywhere in the window. The app hears keys through a subscription,
    /// which the simulator does not run, so the key goes to `update` directly.
    fn press(&mut self, key: Named) {
        let _ = self.app.update(Message::Key(Key::Named(key), Modifiers::empty()));
    }
    /// Ctrl+, opens Settings from the launcher.
    fn open_settings(&mut self) {
        let _ = self
            .app
            .update(Message::Key(Key::Character(",".into()), Modifiers::COMMAND));
        assert!(self.shows("Settings"));
    }
    /// Filters the workspace to one computer, then opens its edit button.
    fn edit_in_browse(&mut self, name: &str) {
        assert_eq!(self.app.page, Page::Computers);
        self.type_into(FILTER, name);
        let _ = self.click("Edit");
        assert_eq!(self.computer_form().name, name);
    }
    /// Opens a saved computer the way a user does and signs in; returns the new session.
    fn connect(&mut self, name: &str, password: &str) -> String {
        let _ = self.click(name);
        let _ = self.click("Connect");
        assert!(self.shows(&format!("Connect to {name}")));
        self.type_into(PASSWORD, password);
        let _ = self.click("Connect");
        self.app.sessions.last().expect("a session opened").id.clone()
    }
    /// Types a new address into the Computer box, presses Enter, gives the account and saves.
    fn add_by_address(&mut self, address: &str, username: &str) {
        self.enter(COMPUTER_BOX, address);
        self.type_into(FORM_USERNAME, username);
        let _ = self.click("Save");
    }

    // ---------- session events ----------

    /// What the session processes report at the next poll of the window's timer.
    fn report(&mut self, status: Status) {
        self.demo.borrow_mut().pending = status;
        self.update(Message::Tick);
    }
    /// The computer answered, over UDP v2.
    fn answer(&mut self, session: &str) {
        self.report(Status {
            live: vec![Live {
                session: session.into(),
                transport: Some(udp_v2()),
            }],
            ..Status::default()
        });
    }
    /// The computer refused the sign-in and the session exited saying so.
    fn refuse(&mut self, session: &str) {
        self.report(Status {
            ended: vec![refusal(session)],
            ..Status::default()
        });
    }

    // ---------- reading the window ----------

    fn shows(&self, text: &str) -> bool {
        texts(&mut self.ui()).iter().any(|(content, _)| content == text)
    }
    /// What a text field shows: its value, or its placeholder while it is empty.
    fn field(&self, id: &'static str) -> String {
        match self.ui().find(Id::new(id)) {
            Ok(Target::TextInput { content, .. }) => content,
            other => panic!("no text field {id}: {other:?}"),
        }
    }
    /// The computer dialog's Address field as shown. It has no id of its own; it is the
    /// field after Name.
    fn address_field(&self) -> String {
        let fields = fields(&mut self.ui());
        let name = fields
            .iter()
            .position(|(id, _)| *id == Some(Id::new(FORM_NAME)))
            .expect("the computer dialog is open");
        fields[name + 1].1.clone()
    }
    fn computer_form(&self) -> &ComputerForm {
        self.app
            .dialogs
            .iter()
            .rev()
            .find_map(|d| {
                if let Dialog::Computer(form) = d {
                    Some(form)
                } else {
                    None
                }
            })
            .expect("a computer dialog is open")
    }
    fn toast(&self) -> Option<&str> {
        self.app.toast.as_ref().map(|t| t.text.as_str())
    }

    // ---------- reading the backend ----------

    /// A computer as the backend saved it.
    fn saved(&self, name: &str) -> Profile {
        let demo = self.demo.borrow();
        demo.library
            .computers
            .iter()
            .find(|p| p.name == name)
            .cloned()
            .unwrap_or_else(|| panic!("{name} is not saved"))
    }
    fn saved_names(&self) -> Vec<String> {
        self.demo
            .borrow()
            .library
            .computers
            .iter()
            .map(|p| p.name.clone())
            .collect()
    }
    fn killed(&self) -> Vec<String> {
        self.demo.borrow().killed.clone()
    }
}

/// Every text the view draws, with where it is visible, bottom layer first: a dialog's
/// texts come after those of the window beneath it.
fn texts(ui: &mut Simulator<'_, Message>) -> Vec<(String, Option<Rectangle>)> {
    let mut texts = Vec::new();
    let _ = ui.find(|candidate: Candidate<'_>| -> Option<()> {
        if let Candidate::Text {
            content,
            visible_bounds,
            ..
        } = candidate
        {
            texts.push((content.to_owned(), visible_bounds));
        }
        None
    });
    texts
}
fn topmost(ui: &mut Simulator<'_, Message>, text: &str) -> Option<Rectangle> {
    texts(ui)
        .into_iter()
        .rev()
        .find_map(|(content, bounds)| if content == text { bounds } else { None })
}
/// Every text field with its id and what it shows, in drawing order.
fn fields(ui: &mut Simulator<'_, Message>) -> Vec<(Option<Id>, String)> {
    let mut fields = Vec::new();
    let _ = ui.find(|candidate: Candidate<'_>| -> Option<()> {
        if let Candidate::TextInput { id, state, .. } = candidate {
            fields.push((id.cloned(), state.text().to_owned()));
        }
        None
    });
    fields
}
fn press(ui: &mut Simulator<'_, Message>, at: Point) {
    ui.point_at(at);
    let _ = ui.simulate(click());
}
fn focus(ui: &mut Simulator<'_, Message>, field: &'static str) {
    if let Err(error) = ui.click(Id::new(field)) {
        panic!("cannot click the {field} field: {error}");
    }
}
/// Ctrl+A, then the new text (or Backspace to leave the field empty).
fn replace(ui: &mut Simulator<'_, Message>, text: &str) {
    let _ = ui.simulate([
        Event::Keyboard(keyboard::Event::ModifiersChanged(Modifiers::COMMAND)),
        press_key(Key::Character("a".into()), None),
        release_key(Key::Character("a".into())),
        Event::Keyboard(keyboard::Event::ModifiersChanged(Modifiers::empty())),
    ]);
    let _ = if text.is_empty() {
        ui.tap_key(Named::Backspace)
    } else {
        ui.typewrite(text)
    };
}

fn computer(name: &str, address: &str, username: &str) -> Profile {
    Profile {
        id: uuid::Uuid::new_v4().to_string(),
        name: name.into(),
        address: address.into(),
        username: username.into(),
        ..Profile::draft()
    }
}
fn two_computers() -> Demo {
    Demo::with(Library {
        computers: vec![
            computer("Office PC", "192.0.2.10", "alex"),
            computer("Lab", "192.0.2.20", "alex"),
        ],
        ..Library::default()
    })
}
fn udp_v2() -> Transport {
    Transport {
        transport: "udp".into(),
        udp_version: Some(2),
        label: "UDP v2".into(),
    }
}
fn refusal(session: &str) -> Ended {
    Ended {
        session: session.into(),
        code: Some(76),
        report: Some(Report {
            state: "failed".into(),
            reason: "credentials".into(),
            message: REFUSED.into(),
            detail: "CredSSP: LOGON_FAILURE".into(),
        }),
    }
}

// ---------- the simple window ----------

#[test]
fn startup_does_not_touch_inbound_sharing() {
    let launcher = Launcher::simple();
    assert_eq!(
        launcher.app.host.status, None,
        "no GNOME Remote Desktop command runs before Settings opens"
    );
    assert!(!launcher.app.host.busy);
}

#[test]
fn the_empty_computer_box_hints_at_supported_input() {
    let launcher = Launcher::simple();
    assert!(launcher.app.computer_box.is_empty());
    assert_eq!(launcher.field(COMPUTER_BOX), "Computer name or IP address");
}

#[test]
fn a_partial_ip_is_a_new_address_not_the_saved_computer_it_begins() {
    let mut launcher = Launcher::simple();
    launcher.type_into(COMPUTER_BOX, "192.0.2.1");
    assert!(launcher.shows("New computer at 192.0.2.1. Enter asks for the account."));
    assert_eq!(
        launcher.app.chosen, None,
        "192.0.2.1 must not pick the saved 192.0.2.10"
    );
}

#[test]
fn enter_on_a_new_address_opens_the_computer_dialog_with_a_blank_name_and_that_address() {
    let mut launcher = Launcher::simple();
    launcher.enter(COMPUTER_BOX, "192.0.2.1");
    assert!(launcher.shows("Finish this computer"));
    assert_eq!(launcher.computer_form().name, "");
    assert_eq!(launcher.address_field(), "192.0.2.1");
    assert_eq!(
        launcher.saved_names(),
        ["Office PC", "Lab"],
        "nothing is saved before Save"
    );
}

#[test]
fn the_name_is_optional_and_defaults_to_the_address() {
    let mut launcher = Launcher::simple();
    launcher.enter(COMPUTER_BOX, "192.0.2.30");
    assert!(launcher.shows("Name (optional)"));
    launcher.type_into(FORM_USERNAME, "alex");
    let _ = launcher.click("Save");
    let saved = launcher
        .demo
        .borrow()
        .library
        .computers
        .last()
        .cloned()
        .expect("a saved computer");
    assert_eq!(
        (saved.name.as_str(), saved.address.as_str()),
        ("192.0.2.30", "192.0.2.30")
    );
}

#[test]
fn cancelling_the_computer_dialog_saves_nothing() {
    let mut launcher = Launcher::simple();
    launcher.enter(COMPUTER_BOX, "192.0.2.1");
    let _ = launcher.click("Cancel");
    assert!(launcher.app.dialogs.is_empty());
    assert_eq!(launcher.saved_names(), ["Office PC", "Lab"]);
    assert!(!launcher.shows("192.0.2.1"), "the Recent list gained nothing");
}

#[test]
fn adding_a_microphone_requires_a_fresh_choice_to_share_all_devices() {
    let mut launcher = Launcher::simple();
    let _ = launcher.click("Show options");
    let _ = launcher.click("Let Windows use any speaker");
    assert!(launcher.app.options.multiple_audio_devices);
    assert!(!launcher.app.options.microphone);
    let _ = launcher.click("Microphone");
    assert!(launcher.app.options.microphone);
    assert!(!launcher.app.options.multiple_audio_devices);
    let _ = launcher.click("Play remote audio here");
    let _ = launcher.click("Let Windows use any microphone");
    launcher.enter(COMPUTER_BOX, "192.0.2.30");
    assert!(launcher.computer_form().options.multiple_audio_devices);
    launcher.type_into(FORM_USERNAME, "alex");
    let _ = launcher.click("Save");
    let saved = launcher.saved("192.0.2.30");
    assert!(saved.multiple_audio_devices && saved.microphone && !saved.audio);
    assert!(!launcher.saved("Lab").multiple_audio_devices);
}

#[test]
fn the_editor_requires_a_new_choice_when_adding_speakers_to_microphones() {
    let mut launcher = Launcher::browse();
    launcher.edit_in_browse("Office PC");
    let _ = launcher.click("Play remote audio here");
    assert!(!launcher.shows("Let Windows use any speaker"));
    let _ = launcher.click("Send my microphone to the remote computer");
    let _ = launcher.click("Let Windows use any microphone");
    assert!(launcher.computer_form().options.multiple_audio_devices);
    let _ = launcher.click("Play remote audio here");
    assert!(!launcher.computer_form().options.multiple_audio_devices);
    let _ = launcher.click("Let Windows use any speaker or microphone");
    let _ = launcher.click("Save");
    let saved = launcher.saved("Office PC");
    assert!(saved.multiple_audio_devices && saved.audio && saved.microphone);
    assert!(!launcher.saved("Lab").multiple_audio_devices);
}

#[test]
fn unticked_options_carry_into_the_new_computer_and_are_saved() {
    let mut launcher = Launcher::simple();
    let _ = launcher.click("Show options");
    let _ = launcher.click("Share the clipboard");
    let _ = launcher.click("Play remote audio here");
    launcher.enter(COMPUTER_BOX, "192.0.2.30");
    let draft = launcher.computer_form().options;
    assert!(
        !draft.clipboard && !draft.audio,
        "the dialog starts from the window's options"
    );
    launcher.type_into(FORM_USERNAME, "alex");
    let _ = launcher.click("Save");
    let saved = launcher.saved("192.0.2.30");
    assert!(!saved.clipboard && !saved.audio);
}

#[test]
fn failing_to_save_connection_options_stops_sign_in_until_the_save_succeeds() {
    let mut launcher = Launcher::simple();
    let _ = launcher.click("Office PC");
    let _ = launcher.click("Show options");
    let _ = launcher.click("Share the clipboard");
    let _ = launcher.click("Play remote audio here");
    launcher.backend_errors.borrow_mut().save_profile = Some("The library could not be saved.".into());

    let _ = launcher.click("Connect");

    assert!(launcher.shows("The library could not be saved."));
    assert!(
        launcher.app.password_dialog().is_none(),
        "a failed save must not continue with the old clipboard and audio settings"
    );
    assert!(launcher.demo.borrow().launches.is_empty());
    assert!(launcher.saved("Office PC").clipboard);
    assert!(!launcher.app.options.clipboard && !launcher.app.options.audio);

    launcher.backend_errors.borrow_mut().save_profile = None;
    let _ = launcher.click("Connect");

    assert!(launcher.shows("Connect to Office PC"));
    let saved = launcher.saved("Office PC");
    assert!(!saved.clipboard && !saved.audio);
    launcher.type_into(PASSWORD, "dummy-test-only");
    let _ = launcher.click("Connect");
    assert_eq!(launcher.demo.borrow().launches.len(), 1);
}

#[test]
fn options_for_a_new_computer_survive_typing_past_a_saved_one() {
    let demo = Demo::with(Library {
        computers: vec![computer("Office PC", "192.0.2.10", "alex")],
        ..Library::default()
    });
    let mut launcher = Launcher::open(demo);
    let _ = launcher.click("Show options");
    let _ = launcher.click("Share the clipboard");
    // Typed one key at a time: "1" alone names the saved computer and brings its options.
    launcher.enter(COMPUTER_BOX, "192.0.2.30");
    assert!(
        !launcher.computer_form().options.clipboard,
        "the unticked clipboard comes back once the box stops naming Office PC"
    );
}

#[test]
fn one_click_after_typing_reaches_the_button_it_is_on() {
    let mut launcher = Launcher::simple();
    launcher.type_into(COMPUTER_BOX, "Office");
    assert!(launcher.shows("Matching computers"));
    assert!(launcher.shows("Office PC"));
    assert!(!launcher.shows("Lab"));
    let _ = launcher.click("Connect");
    assert!(launcher.shows("Connect to Office PC"));
}

#[test]
fn finishing_a_computer_continues_to_its_password_dialog() {
    let mut launcher = Launcher::simple();
    launcher.add_by_address("192.0.2.30", "alex");
    assert!(launcher.shows("Connect to 192.0.2.30"));
    assert!(launcher.shows("alex at 192.0.2.30"));
}

#[test]
fn connecting_launches_that_computer_and_drops_the_password() {
    let mut launcher = Launcher::simple();
    launcher.add_by_address("192.0.2.30", "alex");
    launcher.type_into(PASSWORD, "dummy-test-only");
    let _ = launcher.click("Connect");
    let id = launcher.saved("192.0.2.30").id;
    assert_eq!(
        launcher.demo.borrow().launches,
        [(id, "demo-session-1".to_owned(), false)]
    );
    assert!(
        launcher.app.password_dialog().is_none(),
        "the password went with its dialog"
    );
    assert!(!launcher.shows("Connect to 192.0.2.30"));
}

#[test]
fn launching_alone_does_not_stamp_last_opened() {
    let mut launcher = Launcher::simple();
    let _ = launcher.connect("Office PC", "dummy-test-only");
    // Still connecting: the session is running but has published no transport.
    launcher.report(Status::default());
    assert_eq!(launcher.saved("Office PC").last_connected, "");
}

#[test]
fn a_connected_session_stamps_last_opened_and_shows_its_transport() {
    let mut launcher = Launcher::simple();
    let session = launcher.connect("Office PC", "dummy-test-only");
    launcher.answer(&session);
    assert!(parse_iso(&launcher.saved("Office PC").last_connected).is_some());
    assert!(launcher.shows("UDP v2"));
}

#[test]
fn a_connection_finishing_in_another_window_only_updates_last_opened() {
    let mut launcher = Launcher::simple();
    let session = launcher.connect("Office PC", "test-only");
    let mut other = launcher.saved("Office PC");
    other.name = "Renamed PC".into();
    other.microphone = !other.microphone;
    launcher.demo.borrow_mut().library.upsert(other.clone()).unwrap();
    launcher.answer(&session);
    let latest = launcher.saved("Renamed PC");
    assert!(parse_iso(&latest.last_connected).is_some());
    other.last_connected = latest.last_connected.clone();
    assert_eq!(latest, other);
}

#[test]
fn delayed_sign_in_does_not_restore_a_deleted_computer_or_update_a_new_account() {
    for removed in [true, false] {
        let mut launcher = Launcher::simple();
        let session = launcher.connect_remembering("Office PC", "test-only");
        let mut profile = launcher.saved("Office PC");
        let original = Credentials::from(&profile);
        if removed {
            launcher.demo.borrow_mut().library.remove(&profile.id);
        } else {
            profile.username = "replacement".into();
            launcher.demo.borrow_mut().library.upsert(profile.clone()).unwrap();
        }
        launcher.answer(&session);
        let demo = launcher.demo.borrow();
        assert_eq!(demo.library.get(&profile.id), (!removed).then_some(&profile));
        assert!(!demo.passwords.contains_key(&original));
        assert!(!demo.passwords.contains_key(&Credentials::from(&profile)));
    }
}

#[test]
fn a_server_disconnect_explains_the_end_without_prompting_for_another_password() {
    let mut launcher = Launcher::simple();
    let session = launcher.connect("Office PC", "test-only");
    launcher.answer(&session);
    launcher.report(Status {
        ended: vec![Ended {
            session,
            code: Some(0),
            report: Some(Report {
                state: "ended".into(),
                message: "Windows ended the remote session.".into(),
                ..Report::default()
            }),
        }],
        ..Status::default()
    });
    assert!(launcher.shows("Office PC: Windows ended the remote session."));
    assert!(launcher.app.password_dialog().is_none());
    assert!(launcher.app.sessions.is_empty());
}

#[test]
fn a_refused_sign_in_reopens_the_password_dialog_saying_why_with_an_empty_field() {
    let mut launcher = Launcher::simple();
    let session = launcher.connect("Office PC", "wrong password");
    launcher.refuse(&session);
    assert!(launcher.shows("Connect to Office PC"));
    assert!(launcher.shows(REFUSED));
    assert_eq!(launcher.field(PASSWORD), "");
    assert!(launcher.app.sessions.is_empty());
}

// ---------- resolution ----------

#[test]
fn a_fixed_resolution_is_chosen_from_the_list_and_saved() {
    let mut launcher = Launcher::browse();
    launcher.edit_in_browse("Office PC");
    assert!(launcher.shows("Resolution"));
    // The drop-down draws its entries itself; the choice arrives as the message it sends.
    let _ = launcher.app.update(Message::FormResolution(Some((1920, 1080))));
    let _ = launcher.click("Save");
    assert_eq!(launcher.saved("Office PC").resolution, "1920x1080");
}

#[test]
fn the_simple_window_options_carry_a_resolution_into_the_connection() {
    let mut launcher = Launcher::simple();
    let _ = launcher.click("Office PC");
    let _ = launcher.click("Show options");
    assert!(launcher.shows("Resolution"));
    let _ = launcher.app.update(Message::SetResolution(Some((2560, 1440))));
    let _ = launcher.click("Connect");
    assert_eq!(launcher.saved("Office PC").resolution, "2560x1440");
}

#[test]
fn a_library_without_a_fixed_resolution_is_written_as_older_releases_expect() {
    let json = serde_json::to_string(&Profile::draft()).unwrap();
    assert!(!json.contains("resolution"));
    let mut fixed = Profile::draft();
    fixed.resolution = "1920x1080".into();
    assert!(
        serde_json::to_string(&fixed)
            .unwrap()
            .contains(r#""resolution":"1920x1080""#)
    );
}

#[test]
fn only_sizes_windows_accepts_are_valid_resolutions() {
    use crate::library::parse_resolution;
    assert_eq!(parse_resolution("1920x1080"), Some((1920, 1080)));
    assert_eq!(parse_resolution("1366x768"), Some((1366, 768)));
    for bad in ["", "1921x1080", "320x200", "9000x1080", "1920", "1920x", "wide"] {
        assert_eq!(parse_resolution(bad), None, "{bad}");
    }
}

// ---------- remembered passwords ----------

impl Launcher {
    /// Signs in to a computer with Remember ticked; returns the new session.
    fn connect_remembering(&mut self, name: &str, password: &str) -> String {
        let _ = self.click(name);
        let _ = self.click("Connect");
        self.type_into(PASSWORD, password);
        let _ = self.click("Remember this password");
        let _ = self.click("Connect");
        self.app.sessions.last().expect("a session opened").id.clone()
    }
    fn remembered(&self, name: &str) -> Option<String> {
        let credentials = Credentials::from(&self.saved(name));
        self.demo.borrow().passwords.get(&credentials).cloned()
    }
    /// The user closed the desktop window.
    fn close_cleanly(&mut self, session: &str) {
        self.report(Status {
            ended: vec![Ended {
                session: session.into(),
                code: Some(0),
                report: None,
            }],
            ..Status::default()
        });
    }
    fn remember(&self, name: &str, password: &str) {
        let credentials = Credentials::from(&self.saved(name));
        self.demo.borrow_mut().passwords.insert(credentials, password.into());
    }
}

#[test]
fn a_remembered_password_connects_the_next_time_without_asking() {
    let mut launcher = Launcher::simple();
    let session = launcher.connect_remembering("Office PC", "dummy-test-only");
    assert_eq!(launcher.remembered("Office PC"), None);
    launcher.answer(&session);
    assert_eq!(launcher.remembered("Office PC").as_deref(), Some("dummy-test-only"));
    launcher.close_cleanly(&session);

    let _ = launcher.click("Connect");

    assert!(launcher.app.password_dialog().is_none(), "nothing to type");
    assert_eq!(launcher.demo.borrow().launches.len(), 2);
}

#[test]
fn a_password_is_only_remembered_when_asked() {
    let mut launcher = Launcher::simple();
    let _ = launcher.connect("Office PC", "dummy-test-only");
    assert_eq!(launcher.remembered("Office PC"), None);
}

#[test]
fn a_refused_remembered_password_is_preserved_until_a_replacement_works() {
    let mut launcher = Launcher::simple();
    launcher.remember("Office PC", "outdated");
    let _ = launcher.click("Office PC");
    let _ = launcher.click("Connect");
    let session = launcher
        .app
        .sessions
        .last()
        .expect("connected with the remembered password")
        .id
        .clone();

    launcher.refuse(&session);

    assert_eq!(launcher.remembered("Office PC").as_deref(), Some("outdated"));
    assert!(launcher.shows(REFUSED));
    assert!(
        launcher.app.password_dialog().is_some_and(|f| f.remember),
        "Remember stays ticked so the new password replaces the old one"
    );
    launcher.type_into(PASSWORD, "replacement");
    let _ = launcher.click("Connect");
    let replacement = launcher.app.sessions.last().unwrap().id.clone();
    assert_eq!(launcher.remembered("Office PC").as_deref(), Some("outdated"));
    launcher.answer(&replacement);
    assert_eq!(launcher.remembered("Office PC").as_deref(), Some("replacement"));
    launcher.close_cleanly(&replacement);
    let _ = launcher.click("Connect");
    assert!(launcher.app.password_dialog().is_none());
}

#[test]
fn cancelling_a_refusal_does_not_repeat_the_automatic_attempt() {
    let mut launcher = Launcher::simple();
    launcher.remember("Office PC", "previous");
    let _ = launcher.click("Office PC");
    let _ = launcher.click("Connect");
    let session = launcher.app.sessions.last().unwrap().id.clone();
    launcher.refuse(&session);
    let _ = launcher.click("Cancel");
    let _ = launcher.click("Connect");
    assert!(launcher.app.password_dialog().is_some_and(|form| form.lookup.is_none()));
    assert_eq!(launcher.demo.borrow().launches.len(), 1);
    assert_eq!(launcher.remembered("Office PC").as_deref(), Some("previous"));
}

#[test]
fn a_failed_attempt_never_replaces_an_existing_keyring_entry() {
    let mut launcher = Launcher::simple();
    let session = launcher.connect_remembering("Office PC", "unconfirmed");
    launcher.remember("Office PC", "existing");
    launcher.refuse(&session);
    assert_eq!(launcher.remembered("Office PC").as_deref(), Some("existing"));
}

#[test]
fn a_pending_save_does_not_follow_an_edited_profile() {
    let mut launcher = Launcher::simple();
    let session = launcher.connect_remembering("Office PC", "unconfirmed");
    let mut edited = launcher.saved("Office PC");
    edited.address = "192.0.2.202".into();
    launcher.app.library.upsert(edited).unwrap();
    launcher.answer(&session);
    assert!(launcher.demo.borrow().passwords.is_empty());
}

#[test]
fn a_failed_keyring_save_still_connects_and_says_so() {
    let mut launcher = Launcher::simple();
    launcher.backend_errors.borrow_mut().save_password = Some("The keyring did not answer.".into());
    let session = launcher.connect_remembering("Office PC", "dummy-test-only");
    launcher.answer(&session);
    assert_eq!(launcher.demo.borrow().launches.len(), 1);
    assert!(launcher.shows("The password was not remembered. The keyring did not answer."));
}

#[test]
fn a_remembered_password_can_be_forgotten_from_the_computer_dialog() {
    let mut launcher = Launcher::browse();
    launcher.remember("Office PC", "dummy-test-only");
    launcher.edit_in_browse("Office PC");
    assert!(launcher.shows("A password is remembered for this computer."));

    let _ = launcher.click("Forget");

    assert_eq!(launcher.remembered("Office PC"), None);
    assert!(!launcher.shows("A password is remembered for this computer."));
}

#[test]
fn editing_credentials_discards_pending_password_presence() {
    for change in [
        Message::FormAddress("192.0.2.99".into()),
        Message::FormUsername("someone-else".into()),
    ] {
        let mut launcher = Launcher::browse();
        launcher.remember("Office PC", "original-secret");
        let profile = launcher.saved("Office PC");
        let (reply, pending) = iced::futures::channel::oneshot::channel();
        launcher.backend_errors.borrow_mut().pending_presence = Some(pending);
        let lookup = launcher.app.update(Message::Edit(profile.id.clone()));
        launcher.update(change);
        reply.send(Ok(true)).unwrap();
        launcher.finish_credentials(lookup);
        assert!(
            !launcher.shows("Forget"),
            "the old identity's reply must not offer Forget"
        );
        launcher.update(Message::FormForgetPassword);
        let _ = launcher.click("Cancel");
        assert_eq!(launcher.remembered("Office PC").as_deref(), Some("original-secret"));
        assert_eq!(launcher.saved("Office PC"), profile);
    }
}

#[test]
fn editing_credentials_hides_loaded_presence_and_rejects_a_queued_forget() {
    for change in [
        Message::FormAddress("192.0.2.99".into()),
        Message::FormUsername("someone-else".into()),
    ] {
        let mut launcher = Launcher::browse();
        launcher.remember("Office PC", "original-secret");
        launcher.edit_in_browse("Office PC");
        assert!(launcher.shows("Forget"));
        launcher.update(change);
        let forget_visible = launcher.shows("Forget");
        // This click could already have been queued while the previous view was visible.
        launcher.update(Message::FormForgetPassword);
        let _ = launcher.click("Cancel");
        assert_eq!(launcher.remembered("Office PC").as_deref(), Some("original-secret"));
        assert!(!forget_visible, "the changed identity must hide the previous password");
    }
}

#[test]
fn editing_credentials_back_to_the_saved_identity_restores_forget() {
    let mut launcher = Launcher::browse();
    launcher.remember("Office PC", "original-secret");
    let profile = launcher.saved("Office PC");
    launcher.edit_in_browse("Office PC");
    launcher.update(Message::FormName("A different display name".into()));
    launcher.update(Message::FormAddress(format!(" {} ", profile.address)));
    assert!(
        launcher.shows("Forget"),
        "display names and trimmed whitespace do not retarget credentials"
    );
    launcher.update(Message::FormUsername("someone-else".into()));
    assert!(!launcher.shows("Forget"));
    launcher.update(Message::FormUsername(format!(" {} ", profile.username)));
    assert!(
        launcher.shows("Forget"),
        "returning to the saved identity must refresh its keyring presence"
    );
    let _ = launcher.click("Forget");
    assert_eq!(launcher.remembered("Office PC"), None);
}

#[test]
fn moving_a_computer_to_another_address_or_account_forgets_its_password() {
    for (field, value) in [("address", "192.0.2.99"), ("username", "someone-else")] {
        let mut launcher = Launcher::browse();
        launcher.remember("Office PC", "dummy-test-only");
        launcher.edit_in_browse("Office PC");
        let message = match field {
            "address" => Message::FormAddress(value.into()),
            _ => Message::FormUsername(value.into()),
        };
        let _ = launcher.app.update(message);
        let _ = launcher.click("Save");
        assert_eq!(launcher.remembered("Office PC"), None, "{field} changed");
    }
}

#[test]
fn a_failed_forget_never_reuses_the_old_secret_after_retargeting_or_restart() {
    for (field, value) in [("address", "192.0.2.99"), ("username", "someone-else")] {
        let mut launcher = Launcher::browse();
        launcher.remember("Office PC", "old-account-secret");
        let old = Credentials::from(&launcher.saved("Office PC"));
        launcher.backend_errors.borrow_mut().forget_password = Some("The keyring is locked.".into());
        launcher.edit_in_browse("Office PC");
        launcher.update(match field {
            "address" => Message::FormAddress(value.into()),
            _ => Message::FormUsername(value.into()),
        });
        let _ = launcher.click("Save");
        assert!(launcher.demo.borrow().passwords.contains_key(&old));
        assert!(
            launcher
                .toast()
                .is_some_and(|text| text.contains("could not be forgotten"))
        );

        // Reopen with the persisted library and the unchanged keyring contents.
        let mut demo = Demo::with(launcher.demo.borrow().library.clone());
        demo.passwords = launcher.demo.borrow().passwords.clone();
        let mut reopened = Launcher::open(demo);
        let _ = reopened.click("Office PC");
        let _ = reopened.click("Connect");
        assert!(
            reopened.app.sessions.is_empty(),
            "{field}: old secret must not launch the new account"
        );
        assert!(reopened.app.password_dialog().is_some());
    }
}

#[test]
fn finishing_an_empty_keyring_lookup_keeps_the_password_field_focused() {
    use iced_test::core::{clipboard, widget::operation::focusable};
    use iced_test::runtime::{UserInterface, user_interface};

    let mut launcher = Launcher::simple();
    let id = launcher.saved("Office PC").id;
    let lookup = launcher.app.update(Message::RowPressed(id));
    assert!(launcher.app.password_dialog().unwrap().lookup.is_some());
    let size = WINDOW_SIZE;
    let mut renderer = iced::Renderer::new(style::ui_font(), 13.into());
    // Keep the actual widget tree between renders. Building a fresh simulator
    // and clicking the field for every keystroke would mask a focus loss.
    let mut ui = UserInterface::build(
        view::view(&launcher.app),
        size,
        user_interface::Cache::default(),
        &mut renderer,
    );
    ui.operate(&renderer, &mut focusable::focus(Id::new(PASSWORD)));
    let cache = ui.into_cache();
    launcher.finish_credentials(lookup);
    assert!(launcher.app.password_dialog().unwrap().lookup.is_none());
    let mut ui = UserInterface::build(view::view(&launcher.app), size, cache, &mut renderer);
    let mut messages = Vec::new();
    let _ = ui.update(
        &iced_test::simulator::typewrite("x").collect::<Vec<_>>(),
        mouse::Cursor::Unavailable,
        &mut renderer,
        &mut clipboard::Null,
        &mut messages,
    );
    assert!(matches!(messages.as_slice(), [Message::PasswordInput(value)] if value.as_str() == "x"));
}

#[test]
fn a_slow_keyring_lookup_leaves_typing_responsive_and_cannot_replace_the_typed_password() {
    let mut launcher = Launcher::simple();
    let id = launcher.saved("Office PC").id;
    let (reply, pending) = iced::futures::channel::oneshot::channel();
    launcher.backend_errors.borrow_mut().pending_password = Some(pending);
    let lookup = launcher.app.update(Message::RowPressed(id));
    assert!(launcher.app.password_dialog().is_some_and(|form| form.lookup.is_some()));
    launcher.type_into(PASSWORD, "new-password");
    reply.send(Ok(Some("old-password".to_owned().into()))).unwrap();
    launcher.finish_credentials(lookup);
    assert!(launcher.app.sessions.is_empty());
    assert_eq!(
        launcher.app.password_dialog().unwrap().password.as_str(),
        "new-password"
    );
}

#[test]
fn cancelled_and_reopened_sign_in_ignores_the_previous_keyring_reply() {
    let mut launcher = Launcher::simple();
    let id = launcher.saved("Office PC").id;
    let (reply, pending) = iced::futures::channel::oneshot::channel();
    launcher.backend_errors.borrow_mut().pending_password = Some(pending);
    let lookup = launcher.app.update(Message::RowPressed(id.clone()));
    launcher.update(Message::CloseDialog);
    launcher.update(Message::RowPressed(id));
    reply.send(Ok(Some("cancelled-secret".to_owned().into()))).unwrap();
    launcher.finish_credentials(lookup);
    assert!(launcher.app.sessions.is_empty());
    assert!(launcher.app.password_dialog().is_some());
}

#[test]
fn a_keyring_reply_cannot_launch_a_changed_or_deleted_profile() {
    for deleted in [false, true] {
        let mut launcher = Launcher::simple();
        let mut profile = launcher.saved("Office PC");
        let (reply, pending) = iced::futures::channel::oneshot::channel();
        launcher.backend_errors.borrow_mut().pending_password = Some(pending);
        let lookup = launcher.app.update(Message::RowPressed(profile.id.clone()));
        if deleted {
            launcher.app.library.remove(&profile.id);
        } else {
            profile.address = "192.0.2.99".into();
            launcher.app.library.upsert(profile).unwrap();
        }
        reply.send(Ok(Some("original-host-secret".to_owned().into()))).unwrap();
        launcher.finish_credentials(lookup);
        assert!(launcher.app.sessions.is_empty());
        assert!(launcher.demo.borrow().launches.is_empty());
    }
}

#[test]
fn a_refusal_from_a_previous_endpoint_does_not_forget_the_new_endpoints_secret() {
    let mut launcher = Launcher::simple();
    let session = launcher.connect_remembering("Office PC", "old-secret");
    let mut profile = launcher.saved("Office PC");
    profile.address = "192.0.2.99".into();
    launcher.app.library.upsert(profile.clone()).unwrap();
    launcher.demo.borrow_mut().library.upsert(profile.clone()).unwrap();
    launcher
        .demo
        .borrow_mut()
        .passwords
        .insert(Credentials::from(&profile), "new-secret".into());
    launcher.refuse(&session);
    assert_eq!(launcher.remembered("Office PC").as_deref(), Some("new-secret"));
    assert!(launcher.app.password_dialog().is_none());
}

#[test]
fn keyring_completion_debug_output_redacts_passwords() {
    let profile = two_computers().library.computers.remove(0);
    let message = Message::PasswordLoaded {
        request: 1,
        credentials: Credentials::from(&profile),
        result: Ok(Some("dummy-credential-that-must-stay-private".to_owned().into())),
    };
    assert!(!format!("{message:?}").contains("dummy-credential-that-must-stay-private"));
}

#[test]
fn removing_a_computer_forgets_its_password() {
    let mut launcher = Launcher::browse();
    launcher.remember("Office PC", "dummy-test-only");
    let id = launcher.saved("Office PC").id;
    launcher.edit_in_browse("Office PC");
    let _ = launcher.click("Remove");
    let _ = launcher.click("Remove");
    assert!(!launcher.demo.borrow().passwords.keys().any(|key| key.profile_id == id));
}

#[test]
fn a_refusal_for_another_session_does_not_repoint_the_open_password_dialog() {
    let mut launcher = Launcher::simple();
    let office = launcher.connect("Office PC", "wrong password");
    let lab = launcher.connect("Lab", "wrong password");
    launcher.refuse(&lab);
    launcher.refuse(&office);
    // The password being typed must still go to Lab; Office PC's refusal is only reported.
    assert!(launcher.shows("Connect to Lab"));
    assert!(!launcher.shows("Connect to Office PC"));
    assert_eq!(
        launcher.app.password_dialog().map(|f| f.profile.clone()),
        Some(launcher.saved("Lab").id)
    );
    assert_eq!(
        launcher.toast(),
        Some("Office PC: The user name or password is incorrect.")
    );
}

#[test]
fn typing_a_saved_name_restores_its_options() {
    let mut launcher = Launcher::simple();
    let _ = launcher.click("Show options");
    let _ = launcher.click("Share the clipboard");
    assert!(!launcher.app.options.clipboard);
    launcher.type_into(COMPUTER_BOX, "Office PC");
    assert!(launcher.app.options.clipboard, "Office PC shares the clipboard");
    assert!(launcher.shows("User name"));
    let _ = launcher.click("Share the clipboard");
    let _ = launcher.click("Hide options");
    let _ = launcher.click("Office PC");
    assert!(!launcher.app.options.clipboard);
    assert_eq!(launcher.field(COMPUTER_BOX), "192.0.2.10");
    assert!(
        !launcher.shows("Lab"),
        "selecting a match keeps the row order stable for a second click"
    );
}

#[test]
fn editing_the_selected_computer_in_browse_updates_the_next_simple_connection() {
    let mut launcher = Launcher::simple();
    let _ = launcher.click("Office PC");
    let _ = launcher.click("Browse");
    launcher.edit_in_browse("Office PC");
    let _ = launcher.click("Share the clipboard");
    let _ = launcher.click("Save");
    assert!(!launcher.saved("Office PC").clipboard);

    let _ = launcher.click("Back");
    let _ = launcher.click("Connect");

    assert!(launcher.shows("Connect to Office PC"));
    assert!(
        !launcher.saved("Office PC").clipboard,
        "connecting must keep the options saved in Browse"
    );
    launcher.type_into(PASSWORD, "dummy-test-only");
    let _ = launcher.click("Connect");
    assert_eq!(launcher.demo.borrow().launches.len(), 1);
}

#[test]
fn editing_another_computer_in_browse_preserves_simple_connection_drafts() {
    // Both an existing computer's unsaved options and a new computer's draft survive.
    for computer_box in ["Lab", "192.0.2.30"] {
        let mut launcher = Launcher::simple();
        launcher.type_into(COMPUTER_BOX, computer_box);
        let _ = launcher.click("Show options");
        let _ = launcher.click("Share the clipboard");
        let draft = launcher.app.options;
        let chosen = launcher.app.chosen.clone();

        let _ = launcher.click("Browse");
        launcher.edit_in_browse("Office PC");
        let _ = launcher.click("Play remote audio here");
        let _ = launcher.click("Save");
        let _ = launcher.click("Back");

        assert_eq!(launcher.field(COMPUTER_BOX), computer_box);
        assert_eq!(launcher.app.chosen, chosen);
        assert_eq!(launcher.app.options, draft);
        assert!(launcher.saved("Lab").clipboard, "draft options are not saved early");
        assert!(!launcher.saved("Office PC").audio);
    }
}

#[test]
fn clearing_the_computer_box_disables_connect() {
    let mut launcher = Launcher::simple();
    launcher.type_into(COMPUTER_BOX, "Office PC");
    assert!(launcher.app.can_connect_simple());
    launcher.type_into(COMPUTER_BOX, "");
    launcher.press(Named::Escape);
    assert!(launcher.click("Connect").is_empty(), "a disabled Connect sends nothing");
    assert!(launcher.app.dialogs.is_empty());
    assert!(launcher.shows("Pick a computer, or type an address."));
}

#[test]
fn new_computer_keeps_the_typed_address_and_a_blank_name() {
    let mut launcher = Launcher::simple();
    launcher.type_into(COMPUTER_BOX, "192.0.2.40");
    let _ = launcher.click("Add PC");
    assert!(launcher.shows("New computer"));
    assert_eq!(launcher.computer_form().name, "");
    assert_eq!(launcher.address_field(), "192.0.2.40");
}

#[test]
fn removing_a_computer_asks_first_then_removes_it() {
    let mut launcher = Launcher::simple();
    let _ = launcher.click("Lab");
    let _ = launcher.click("Change");
    let _ = launcher.click("Remove");
    assert!(launcher.shows("Remove this computer?"));
    assert_eq!(
        launcher.saved_names(),
        ["Office PC", "Lab"],
        "nothing is removed before the user confirms"
    );
    let _ = launcher.click("Remove");
    assert_eq!(launcher.saved_names(), ["Office PC"]);
    assert!(!launcher.shows("Lab"));
}

#[test]
fn failing_to_remove_a_computer_keeps_it_selected() {
    let mut launcher = Launcher::simple();
    let _ = launcher.click("Lab");
    let selected = launcher.app.chosen.clone();
    let _ = launcher.click("Change");
    let _ = launcher.click("Remove");
    launcher.backend_errors.borrow_mut().delete_profile = Some("The computer could not be removed.".into());

    let _ = launcher.click("Remove");

    assert!(launcher.shows("The computer could not be removed."));
    assert_eq!(launcher.saved_names(), ["Office PC", "Lab"]);
    assert_eq!(launcher.app.chosen, selected);
    assert_eq!(launcher.field(COMPUTER_BOX), "192.0.2.20");
}

#[test]
fn closing_the_window_with_nothing_open_does_not_ask() {
    let mut launcher = Launcher::simple();
    launcher.close_window();
    assert!(launcher.app.dialogs.is_empty());
}

#[test]
fn browse_selects_an_address_and_back_keeps_the_previous_choice() {
    let mut launcher = Launcher::browse();
    let _ = launcher.click("Lab");
    let _ = launcher.click("Select");
    assert_eq!(launcher.field(COMPUTER_BOX), "192.0.2.20");
    let _ = launcher.click("Browse");
    launcher.type_into(FILTER, "Office");
    launcher.open_settings();
    assert!(launcher.ui().find(Id::new(FILTER)).is_err());
    launcher.press(Named::Escape);
    assert_eq!(launcher.field(FILTER), "Office");
    let _ = launcher.click("Office PC");
    let _ = launcher.click("Back");
    assert_eq!(launcher.field(COMPUTER_BOX), "192.0.2.20");
}

#[test]
fn the_previous_full_preference_opens_quick_connect() {
    let mut demo = two_computers();
    demo.library.preferences.layout = Layout::Full;
    let launcher = Launcher::open(demo);
    assert!(launcher.shows("Remote Desktop Connection"));
    assert!(launcher.shows("Browse"));
    assert!(launcher.shows("Office PC"));
}

#[test]
fn failing_to_save_preferences_keeps_the_previous_theme() {
    let mut launcher = Launcher::simple();
    launcher.open_settings();
    launcher.backend_errors.borrow_mut().save_preferences = Some("The preferences could not be saved.".into());
    let _ = launcher.click("Dark appearance");
    assert!(launcher.shows("The preferences could not be saved."));
    assert!(!launcher.app.library.preferences.dark);
    assert!(!launcher.demo.borrow().library.preferences.dark);
}

#[test]
fn settings_choices_answer_to_a_click_on_their_words() {
    let mut launcher = Launcher::simple();
    launcher.open_settings();
    let _ = launcher.click("Dark appearance");
    assert!(launcher.demo.borrow().library.preferences.dark);
}

#[test]
fn the_dark_switch_saves_the_preference() {
    let mut launcher = Launcher::simple();
    launcher.open_settings();
    launcher.click_switch("Dark appearance");
    assert!(launcher.demo.borrow().library.preferences.dark);
    assert!(launcher.app.tokens().dark);
}

// ---------- Browse ----------

#[test]
fn search_enter_on_an_address_opens_the_computer_dialog_with_that_address() {
    let mut launcher = Launcher::browse();
    launcher.enter(FILTER, "192.0.2.50");
    assert!(launcher.shows("Finish this computer"));
    assert_eq!(launcher.address_field(), "192.0.2.50");
    assert_eq!(launcher.computer_form().name, "");
}

#[test]
fn computer_names_are_shown_literally() {
    let mut launcher = Launcher::browse();
    launcher.enter(FILTER, "192.0.2.50");
    launcher.type_into(FORM_NAME, "Test PC <script>");
    let _ = launcher.click("Save");
    launcher.type_into(FILTER, "");
    assert!(launcher.shows("Test PC <script>"));
}

#[test]
fn open_now_with_nothing_open_says_so() {
    let mut launcher = Launcher::browse();
    let _ = launcher.click("Connected");
    assert!(launcher.shows("Nothing open right now"));
}

#[test]
fn disconnecting_a_connected_desktop_asks_first_then_ends_its_session() {
    let mut launcher = Launcher::simple();
    let session = launcher.connect("Office PC", "dummy-test-only");
    launcher.answer(&session);
    let _ = launcher.click("Disconnect");
    assert!(launcher.shows("Disconnect from Office PC?"));
    assert!(launcher.killed().is_empty(), "nothing closes before the user confirms");
    let _ = launcher.click("Disconnect");
    assert_eq!(launcher.killed(), [session]);
    assert!(launcher.app.sessions.is_empty());
}

#[test]
fn disconnecting_a_desktop_still_connecting_does_not_ask() {
    let mut launcher = Launcher::simple();
    let session = launcher.connect("Office PC", "dummy-test-only");
    let _ = launcher.click("Disconnect");
    assert!(launcher.app.dialogs.is_empty());
    assert_eq!(launcher.killed(), [session]);
}

#[test]
fn closing_the_window_with_desktops_open_asks_then_disconnects_them_all() {
    let mut launcher = Launcher::simple();
    let mut open = vec![
        launcher.connect("Office PC", "dummy-test-only"),
        launcher.connect("Lab", "dummy-test-only"),
    ];
    launcher.close_window();
    assert!(launcher.shows("Close Win RDP?"));
    assert!(launcher.shows(
        "2 desktops are still open. The remote sessions stay signed in; every connection from this app closes."
    ));
    assert!(launcher.killed().is_empty(), "nothing closes before the user confirms");
    let _ = launcher.click("Close and disconnect");
    let mut killed = launcher.killed();
    killed.sort();
    open.sort();
    assert_eq!(killed, open);
}

// ---------- helpers ----------

#[test]
fn addresses_are_told_apart_from_computer_names() {
    for address in [
        "192.0.2.1",
        "pc.example.com",
        "office-pc:3390",
        "192.0.2.10:3389",
        "host_1.lan",
    ] {
        assert!(looks_like_address(address), "{address} is an address");
    }
    for other in [
        "",
        "Office PC",
        "office",
        "192.0.2.",
        "pc..lan",
        "host:",
        "host:rdp",
        ":3389",
        "Test PC <script>",
        ".example",
    ] {
        assert!(!looks_like_address(other), "{other:?} is not an address");
    }
}

#[test]
fn last_opened_reads_as_a_day_relative_to_now() {
    let now = parse_iso("2026-09-26T12:00:00.000Z").unwrap();
    let hours_ago = |hours: i64| format_iso(now - hours * 3_600_000);
    assert_eq!(relative_date(&hours_ago(1), now), "today");
    assert_eq!(relative_date(&hours_ago(24), now), "yesterday");
    assert_eq!(relative_date(&hours_ago(47), now), "yesterday");
    assert_eq!(relative_date(&hours_ago(72), now), "3 days ago");
    assert_eq!(relative_date(&hours_ago(29 * 24 + 23), now), "29 days ago");
    assert_eq!(relative_date("2026-08-01T09:30:00.000Z", now), "2026-08-01");
    assert_eq!(relative_date("not a date", now), "before");
}

// ---------- screenshots ----------

/// Redraws the launcher screenshots the README and the website show, from the sample
/// computers, in the light theme.
#[test]
#[ignore = "writes the published screenshots; run with `-- --ignored screenshots`"]
fn screenshots() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the repository root");
    let write = |path: &str, png: &[u8]| std::fs::write(root.join(path), png).unwrap_or_else(|e| panic!("{path}: {e}"));

    // Dark, as the website's guided tour shows it on the blue hero.
    let mut sample = Demo::sample();
    sample.library.preferences.dark = true;
    let simple = Launcher::open(sample);
    write("website/public/assets/launcher.png", &simple.png());

    let mut full = Launcher::open(Demo::sample());
    let session = full.connect("Office PC", "demo");
    full.answer(&session);
    let _ = full.click("Browse");
    let png = full.png();
    write("docs/screenshots/launcher-full.png", &png);
    write("website/public/assets/launcher-full.png", &png);
}

impl Launcher {
    /// The window as a PNG at 1x, drawn by tiny-skia, the renderer the window itself uses,
    /// with no pointer over it. (The simulator's own snapshots are fixed at 2x and add the
    /// renderer's name to the file name.)
    fn png(&self) -> Vec<u8> {
        use iced_test::core::clipboard;
        use iced_test::core::renderer::{Headless, Style};
        use iced_test::futures::futures::executor::block_on;
        use iced_test::runtime::user_interface::{Cache, UserInterface};

        let size = WINDOW_SIZE;
        let theme = self.app.tokens().theme();
        let base = theme.base();
        let mut renderer = block_on(<iced::Renderer as Headless>::new(style::ui_font(), 13.into(), None))
            .expect("the tiny-skia renderer");
        let mut ui = UserInterface::build(view::view(&self.app), size, Cache::default(), &mut renderer);
        let cursor = mouse::Cursor::Unavailable;
        let redraw = Event::Window(window::Event::RedrawRequested(iced::time::Instant::now()));
        let _ = ui.update(&[redraw], cursor, &mut renderer, &mut clipboard::Null, &mut Vec::new());
        ui.draw(
            &mut renderer,
            &theme,
            &Style {
                text_color: base.text_color,
            },
            cursor,
        );
        let (width, height) = (size.width as u32, size.height as u32);
        let rgba = renderer.screenshot(Size::new(width, height), 1.0, base.background_color);
        let rgb: Vec<u8> = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|&[r, g, b, _]| [r, g, b])
            .collect();

        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::High);
        let mut writer = encoder.write_header().expect("a PNG header");
        writer.write_image_data(&rgb).expect("PNG image data");
        writer.finish().expect("a finished PNG");
        png
    }
}

#[test]
fn quick_connect_offers_sharing_without_starting_it() {
    for layout in [Layout::Simple, Layout::Full] {
        let mut demo = Demo::default();
        demo.library.preferences.layout = layout;
        let mut launcher = Launcher::open(demo);
        launcher.click("Share this PC");
        assert!(launcher.app.host.busy);
        assert!(!launcher.app.audio_busy);
        launcher.update(Message::HostLoaded(crate::host::Status {
            available: true,
            supports_login: true,
            ..Default::default()
        }));
        assert!(launcher.shows("Share this desktop"));
        assert!(launcher.shows("Remote Login"));
        assert!(launcher.shows("Turn on"));
        assert!(!launcher.shows("Show sign-in"));
        assert!(!launcher.app.host.busy);
        launcher.click("Turn on");
        assert!(launcher.app.host.busy);
        assert!(launcher.app.host.pass.is_empty());
        assert!(launcher.app.sessions.is_empty());
        launcher.press(Named::Escape);
        assert!(launcher.app.dialogs.is_empty());
    }
}

#[test]
fn zorin_shares_the_signed_in_screen_and_offers_a_way_back_from_an_existing_virtual_monitor() {
    use crate::host::{Listener, Mode, Status, Target};
    let mut launcher = Launcher::simple();
    launcher.click("Share this PC");
    let mut status = Status {
        available: true,
        mirror_only: true,
        extend: true,
        credentials: true,
        supports_login: true,
        address: Some([192, 168, 2, 20].into()),
        ..Default::default()
    };
    launcher.update(Message::HostLoaded(status.clone()));
    assert!(!launcher.shows("Virtual screen"));
    assert_eq!(launcher.app.host.mode, Some(Mode::Mirror));
    launcher.update(Message::HostMode(Mode::Extend));
    assert_eq!(launcher.app.host.mode, Some(Mode::Mirror));
    status.sharing = true;
    let listener = |port| {
        Some(Listener {
            port,
            fingerprint: "demo".into(),
            view_only: false,
        })
    };
    status.desktop = listener(3390);
    status.login = listener(3389);
    assert_eq!(status.endpoint(Target::Desktop), None);
    assert_eq!(status.endpoint(Target::Login).as_deref(), Some("192.168.2.20"));
    launcher.update(Message::HostLoaded(status.clone()));
    assert!(launcher.shows("Switch to mirroring"));
    assert!(!launcher.shows("192.168.2.20:3390"));
    launcher.click("Switch to mirroring");
    assert!(launcher.app.host.busy);
    status.extend = false;
    launcher.update(Message::HostConfigured(Ok(status)));
    assert!(!launcher.shows("Switch to mirroring"));
    assert!(launcher.shows("192.168.2.20:3390"));
    assert!(launcher.shows("Allow remote control"));
}

#[test]
fn a_shortcut_uses_the_negotiated_address_for_each_service() {
    use crate::host::{Listener, Status, Target};
    let mut launcher = Launcher::simple();
    launcher.click("Share this PC");
    let listener = |port| {
        Some(Listener {
            port,
            fingerprint: "demo".into(),
            view_only: false,
        })
    };
    launcher.update(Message::HostLoaded(Status {
        available: true,
        mirror_only: true,
        credentials: true,
        sharing: true,
        desktop: listener(3390),
        supports_login: true,
        login: listener(3389),
        address: Some([192, 168, 2, 20].into()),
        ..Default::default()
    }));
    assert!(launcher.shows("192.168.2.20:3390"));
    assert!(launcher.shows("192.168.2.20"));
    launcher.click("Request a microphone in the next .rdp file");
    assert!(launcher.app.host.shortcut_microphone);
    for (index, expected) in [Target::Desktop, Target::Login].into_iter().enumerate() {
        let messages = launcher.act(|ui| {
            let buttons: Vec<_> = texts(ui)
                .into_iter()
                .filter_map(|(text, bounds)| (text == "Save .rdp").then_some(bounds))
                .collect();
            assert_eq!(buttons.len(), 2);
            let desktop = buttons[0].expect("the desktop shortcut is visible");
            let login = buttons[1].expect("the Remote Login shortcut is visible");
            assert!(
                login.height + 0.5 >= desktop.height,
                "the footer must not clip the sign-in shortcut"
            );
            press(ui, [desktop, login][index].center());
        });
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, Message::HostSaveShortcut(target) if *target == expected)),
            "the {expected:?} shortcut must be reachable in the default sharing dialog"
        );
        assert!(!launcher.app.host.shortcut_microphone);
    }
    assert!(!launcher.app.host.busy);
}
