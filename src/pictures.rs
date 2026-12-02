//! Sender pictures in place of initials, wherever a person is shown, from the sources the
//! user orders in Settings › Appearance (`nimbra_core::avatars`). Initials are drawn at once.
//! A picture the store already has follows a moment later, and the rest are asked of the
//! sources in the background, `AT_ONCE` at a time, and fade in.
//!
//! Drawing a person (`Nimbra::face`) notes a sender not known yet, and the notes are sent off
//! once the frame is drawn (`Nimbra::ask_pictures`): first to the store alone, then whatever
//! it lacks to the sources. When another mailbox, thread or search is shown
//! (`Pictures::new_view`), what was still waiting is dropped (who is still on screen is
//! noted again as they are drawn), and a failure or a miss older than a day is asked again.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard};
use std::time::{Duration, Instant};

use futures::channel::mpsc::UnboundedSender;
use nimbra_core::accounts::Held;
use nimbra_core::avatars::{self, AvatarRequest, Picture, Source};
use nimbra_core::mail::Authenticity;
use nimbra_core::rich::ImageKind;
use nimbra_core::settings::AvatarSourceSetting;

use super::*;

/// The most pictures asked of the sources at a time.
pub(super) const AT_ONCE: usize = 4;
/// The size pictures are asked for, one the store keeps: close to an avatar's size on a
/// Retina screen (28 to 36 pt, 56 to 72 pixels). Much larger is shrunk too far to draw
/// smoothly: GPUI scales images without mipmaps, so their edges go jagged.
const PIXELS: u32 = 64;
/// How long a picture that just arrived takes to cover the initials.
const FADE: Duration = Duration::from_millis(180);
/// Past this many senders known, what is known is forgotten (and read again from the store
/// for whoever is on screen).
const MOST_KNOWN: usize = 2000;
/// The most senders waiting to be asked of the sources.
const MOST_WAITING: usize = 256;

/// Whose picture: a sender's address in lowercase, and how far their mail vouches for them.
/// A sender whose mail failed authentication has none.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Face {
    address: String,
    authenticity: Authenticity,
}

impl Face {
    pub(super) fn new(address: &str, authenticity: Authenticity) -> Option<Face> {
        if authenticity == Authenticity::Fail {
            return None;
        }
        let address = address
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>')
            .trim()
            .to_lowercase();
        let (local, domain) = address.rsplit_once('@')?;
        let plain = |part: &str| !part.is_empty() && !part.contains(char::is_whitespace);
        (plain(local) && plain(domain)).then_some(Face {
            address,
            authenticity,
        })
    }

    fn request(&self) -> AvatarRequest {
        AvatarRequest {
            address: self.address.clone(),
            authenticity: self.authenticity,
            pixels: PIXELS,
        }
    }

    /// Names this face's fade, the same in every place it is drawn.
    fn serial(&self, arrival: u64) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.hash(&mut hasher);
        arrival.hash(&mut hasher);
        hasher.finish()
    }
}

/// A picture as drawn, and the source it came from.
#[derive(Clone)]
pub(super) struct Found {
    image: Arc<gpui::Image>,
    source: Source,
}

impl Found {
    /// Off the main thread (where pictures arrive): laid onto white here, once, rather than
    /// over a white disc each time it is drawn.
    fn of(picture: Picture) -> Found {
        let image = match on_white(&picture.bytes) {
            Some(png) => gpui::Image::from_bytes(gpui::ImageFormat::Png, png),
            None => {
                let format = match picture.kind {
                    ImageKind::Png => gpui::ImageFormat::Png,
                    ImageKind::Jpeg => gpui::ImageFormat::Jpeg,
                    ImageKind::Gif => gpui::ImageFormat::Gif,
                    ImageKind::Webp => gpui::ImageFormat::Webp,
                };
                gpui::Image::from_bytes(format, picture.bytes)
            }
        };
        Found {
            image: Arc::new(image),
            source: picture.source,
        }
    }
}

/// A picture with see-through parts laid onto white, as a PNG with none: a logo drawn for a
/// light page stays readable, and nothing under the picture (its initials, the list) shows
/// through it. One solid image has a single smooth edge; a white disc drawn under it would
/// add a second one, which shows as a light fringe round a dark picture or, made smaller,
/// leaves a band at the edge where whatever is under it shows. `None` for a picture with
/// nothing see-through (drawn as it came) or one that can't be read (the store already
/// checked it; drawn as it came, as before). An animated GIF keeps its first frame.
fn on_white(bytes: &[u8]) -> Option<Vec<u8>> {
    let picture = image::load_from_memory(bytes).ok()?;
    if !picture.color().has_alpha() {
        return None;
    }
    let mut pixels = picture.to_rgba8();
    if pixels.pixels().all(|p| p[3] == u8::MAX) {
        return None;
    }
    for p in pixels.pixels_mut() {
        let alpha = u32::from(p[3]);
        for channel in &mut p.0[..3] {
            // Over white: c·a + 255·(1 − a), rounded.
            *channel = ((u32::from(*channel) * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
        }
        p[3] = u8::MAX;
    }
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(pixels)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(png)
}

enum Known {
    /// With when it arrived from a source (and a count naming its fade); `None` for one the
    /// store had, which is drawn at once.
    Found(Found, Option<(Instant, u64)>),
    /// No source has one, as of then.
    Nothing(Instant),
}

/// Where pictures come from: the shared store and the sources, or (sample data) a folder.
pub(super) trait Lookup: Send + Sync {
    /// What the store has, without the network. Blocking (disk).
    fn stored(&self, sources: &[Source], request: &AvatarRequest) -> Option<Picture>;
    /// From the store or else the sources. Blocking (network).
    fn fetch(&self, sources: &[Source], request: &AvatarRequest)
    -> anyhow::Result<Option<Picture>>;
    /// Forgets every picture kept. Blocking (disk).
    fn clear(&self);
}

/// Keeps lookups out of the store while it is cleared: a lookup already running is waited
/// for, and one asked meanwhile finds nothing, so nothing asked before is kept again.
#[derive(Default)]
pub(super) struct ClearGate {
    clearing: AtomicBool,
    clears: AtomicU64,
    lock: RwLock<()>,
}

impl ClearGate {
    /// Leave to use the store, held for as long as the lookup runs; `None` while a clear runs
    /// or once one started after this was asked.
    fn enter(&self) -> Option<RwLockReadGuard<'_, ()>> {
        let clears = self.clears.load(Ordering::SeqCst);
        if self.clearing.load(Ordering::SeqCst) {
            return None;
        }
        let guard = self.lock.read().unwrap_or_else(|e| e.into_inner());
        (self.clears.load(Ordering::SeqCst) == clears).then_some(guard)
    }

    /// Runs `clear` once every lookup already using the store is done.
    fn clear(&self, clear: impl FnOnce()) {
        self.clearing.store(true, Ordering::SeqCst);
        self.clears.fetch_add(1, Ordering::SeqCst);
        {
            let _alone = self.lock.write().unwrap_or_else(|e| e.into_inner());
            clear();
        }
        self.clearing.store(false, Ordering::SeqCst);
    }
}

/// The shared encrypted store (`Store::open_shared("avatars")`) and the sources behind it.
#[derive(Default)]
pub(super) struct Kept {
    /// Opened on first need, off the main thread; `Err` when the keychain refused, so it is
    /// not asked again until the pictures are cleared. Held only to read or set it.
    store: Mutex<Option<Result<Arc<crate::store::Store>, ()>>>,
    /// Held while the store is opened, which can wait on a Keychain prompt: one opening at a
    /// time (one prompt), without holding `store` meanwhile.
    opening: Mutex<()>,
    gate: ClearGate,
}

impl Kept {
    fn store(&self) -> Option<Arc<crate::store::Store>> {
        once_opened(&self.store, &self.opening, || {
            crate::store::Store::open_shared("avatars").map(Arc::new)
        })
    }
}

/// What `slot` holds, opening it first (`open`) if it holds nothing yet. `open` runs with
/// only `opening` held, so a caller reading `slot` never waits for it, and runs once however
/// many ask at the same time; a failure is kept, so it is not asked again.
fn once_opened<T: Clone, E>(
    slot: &Mutex<Option<Result<T, ()>>>,
    opening: &Mutex<()>,
    open: impl FnOnce() -> Result<T, E>,
) -> Option<T> {
    let read = || {
        slot.lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .map(Result::ok)
    };
    if let Some(kept) = read() {
        return kept;
    }
    let _opening = opening.lock().unwrap_or_else(|e| e.into_inner());
    // Another caller may have opened it while this one waited.
    if let Some(kept) = read() {
        return kept;
    }
    let opened = open().map_err(|_| ());
    slot.lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert(opened)
        .clone()
        .ok()
}

impl Lookup for Kept {
    fn stored(&self, sources: &[Source], request: &AvatarRequest) -> Option<Picture> {
        let _entered = self.gate.enter()?;
        let book = crate::system_contacts::book();
        let contacts = book.as_deref().map(|b| b as &dyn avatars::ContactPhotos);
        avatars::cached_with(&*self.store()?, sources, request, contacts)
    }

    fn fetch(
        &self,
        sources: &[Source],
        request: &AvatarRequest,
    ) -> anyhow::Result<Option<Picture>> {
        let _entered = self
            .gate
            .enter()
            .ok_or_else(|| anyhow::anyhow!("the pictures are being cleared"))?;
        let store = self
            .store()
            .ok_or_else(|| anyhow::anyhow!("the pictures' store could not be opened"))?;
        // Apple Contacts' photos are read from the engine's book each time (only for mail
        // that did not fail DMARC, as the engine decides), never copied into the store.
        let book = crate::system_contacts::book();
        let contacts = book.as_deref().map(|b| b as &dyn avatars::ContactPhotos);
        avatars::picture_with(&store, sources, request, contacts)
    }

    fn clear(&self) {
        self.gate.clear(|| {
            if let Some(store) = self.store() {
                avatars::clear(&store);
            }
            // Where brand logos were kept before there were other sources.
            if let Ok(brands) = crate::store::Store::open_shared("brands") {
                avatars::clear(&brands);
            }
            *self.store.lock().unwrap_or_else(|e| e.into_inner()) = None;
        });
    }
}

/// The picture for a new mail's notification from `address`: the store's, else asked of
/// the sources (and kept, so the list has it too), as a PNG, JPEG or GIF. Blocking (disk,
/// network on a miss).
pub(super) fn for_notification(
    lookup: &dyn Lookup,
    sources: &[Source],
    address: &str,
    authenticity: Authenticity,
) -> Option<Vec<u8>> {
    let request = Face::new(address, authenticity)?.request();
    let picture = lookup
        .stored(sources, &request)
        .or_else(|| lookup.fetch(sources, &request).ok().flatten())?;
    if let Some(png) = on_white(&picture.bytes) {
        return Some(png);
    }
    matches!(
        picture.kind,
        ImageKind::Png | ImageKind::Jpeg | ImageKind::Gif
    )
    .then_some(picture.bytes)
}

/// The sources the engine asks only for mail that passed DMARC. A copy of
/// `avatars::Source::needs_pass`, which the engine keeps to itself: the two must agree
/// (the engine's is what decides; this one only spares asking it in vain, and sample data).
fn needs_pass(source: Source) -> bool {
    source == Source::Business
}

/// Whether any source on would be asked about a sender whose mail its provider said nothing
/// of (`Authenticity::Unknown`). When none would, such a sender is not asked about at all,
/// rather than once more beside the same person's passed mail only to find nothing.
pub(super) fn asks_unvouched(sources: &[AvatarSourceSetting]) -> bool {
    sources.iter().any(|setting| {
        setting.enabled && Source::from_id(&setting.id).is_some_and(|source| !needs_pass(source))
    })
}

/// Sample data asks nothing of the network or of the real store: none, or the pictures in a
/// folder (`NIMBRA_PICTURES`, for screenshots), as `<folder>/<source id>/<address>.png`.
pub(super) struct Sample(pub(super) Option<std::path::PathBuf>);

impl Lookup for Sample {
    fn stored(&self, sources: &[Source], request: &AvatarRequest) -> Option<Picture> {
        let folder = self.0.as_ref()?;
        let face = Face::new(&request.address, request.authenticity)?;
        // A file name, never a path out of the folder.
        if face.address.contains(['/', '\\']) || face.address.starts_with('.') {
            return None;
        }
        sources
            .iter()
            .filter(|source| face.authenticity == Authenticity::Pass || !needs_pass(**source))
            .find_map(|&source| {
                let file = folder
                    .join(source.id())
                    .join(format!("{}.png", face.address));
                let bytes = std::fs::read(file).ok()?;
                Some(Picture {
                    bytes,
                    kind: ImageKind::Png,
                    source,
                })
            })
    }

    fn fetch(
        &self,
        sources: &[Source],
        request: &AvatarRequest,
    ) -> anyhow::Result<Option<Picture>> {
        Ok(self.stored(sources, request))
    }

    fn clear(&self) {}
}

/// Every sender picture the app knows, and what is being asked.
pub(super) struct Pictures {
    lookup: Arc<dyn Lookup>,
    /// Bumped when the sources change or the pictures are cleared: answers to questions
    /// asked before are dropped.
    generation: u64,
    known: HashMap<Face, Known>,
    /// Pictures from sources still on, drawn after the sources changed until they are asked
    /// again, so nothing flickers back to initials.
    stale: HashMap<Face, Found>,
    /// Drawn while not known: asked about once the frame is drawn. `wake` says so.
    noted: RefCell<Vec<Face>>,
    wake: Option<UnboundedSender<()>>,
    /// Asked of the store.
    checking: HashSet<Face>,
    /// The store had none: asked of the sources next time without asking the store again.
    not_stored: HashSet<Face>,
    waiting: VecDeque<Face>,
    asking: HashSet<Face>,
    /// Questions out, whichever generation asked them.
    in_flight: usize,
    /// Could not be asked (offline, a server's error): asked again in the next view.
    failed: HashSet<Face>,
    arrivals: u64,
    /// Clears of the store still running: nothing is asked until they are done.
    clearing: usize,
}

impl Pictures {
    pub(super) fn use_kept_lookup(&mut self, sources: &[Source]) {
        self.lookup = Arc::new(Kept::default());
        self.known.clear();
        self.reset(sources);
    }

    /// Where pictures are looked up, for work off the main thread (`for_notification`).
    pub(super) fn lookup(&self) -> Arc<dyn Lookup> {
        self.lookup.clone()
    }

    pub(super) fn new(lookup: Arc<dyn Lookup>, wake: Option<UnboundedSender<()>>) -> Self {
        Pictures {
            lookup,
            generation: 0,
            known: HashMap::new(),
            stale: HashMap::new(),
            noted: RefCell::new(Vec::new()),
            wake,
            checking: HashSet::new(),
            not_stored: HashSet::new(),
            waiting: VecDeque::new(),
            asking: HashSet::new(),
            in_flight: 0,
            failed: HashSet::new(),
            arrivals: 0,
            clearing: 0,
        }
    }

    /// The picture to draw for `face`, and when it arrived (to fade it in). A face not known
    /// yet is noted, to be asked about.
    fn image(&self, face: &Face) -> Shown {
        match self.known.get(face) {
            Some(Known::Found(found, arrived)) => return Some((found.image.clone(), *arrived)),
            Some(Known::Nothing(_)) => return None,
            None => {}
        }
        if !self.underway(face) {
            let mut noted = self.noted.borrow_mut();
            if !noted.contains(face) {
                noted.push(face.clone());
                if noted.len() == 1
                    && let Some(wake) = &self.wake
                {
                    let _ = wake.unbounded_send(());
                }
            }
        }
        self.stale
            .get(face)
            .map(|found| (found.image.clone(), None))
    }

    fn underway(&self, face: &Face) -> bool {
        self.checking.contains(face)
            || self.asking.contains(face)
            || self.failed.contains(face)
            || self.waiting.contains(face)
    }

    /// The faces noted since last asked: those the store has not been asked about (marked
    /// as being asked); the others go to wait for the sources.
    fn plan(&mut self) -> Vec<Face> {
        if self.clearing > 0 {
            return Vec::new();
        }
        let noted = std::mem::take(&mut *self.noted.borrow_mut());
        let mut check = Vec::new();
        for face in noted {
            if self.known.contains_key(&face) || self.underway(&face) {
                continue;
            }
            if self.not_stored.contains(&face) {
                self.wait(face);
            } else {
                self.checking.insert(face.clone());
                check.push(face);
            }
        }
        check
    }

    fn wait(&mut self, face: Face) {
        if self.waiting.len() < MOST_WAITING && !self.waiting.contains(&face) {
            self.waiting.push_back(face);
        }
    }

    /// What the store answered. Whether anything drawn changes.
    fn stored(&mut self, generation: u64, answers: Vec<(Face, Option<Found>)>) -> bool {
        if generation != self.generation {
            return false;
        }
        let mut changed = false;
        for (face, found) in answers {
            self.checking.remove(&face);
            match found {
                Some(found) => {
                    self.stale.remove(&face);
                    self.known.insert(face, Known::Found(found, None));
                    changed = true;
                }
                None => {
                    self.not_stored.insert(face.clone());
                    self.wait(face);
                }
            }
        }
        changed
    }

    /// The next face to ask the sources about, while fewer than `AT_ONCE` are out.
    fn next(&mut self) -> Option<Face> {
        if self.in_flight >= AT_ONCE || self.clearing > 0 {
            return None;
        }
        let face = self.waiting.pop_front()?;
        self.asking.insert(face.clone());
        self.in_flight += 1;
        Some(face)
    }

    /// What the sources answered. Whether anything drawn changes.
    fn answered(
        &mut self,
        generation: u64,
        face: Face,
        answer: anyhow::Result<Option<Found>>,
        now: Instant,
    ) -> bool {
        self.in_flight = self.in_flight.saturating_sub(1);
        if generation != self.generation {
            return false;
        }
        self.asking.remove(&face);
        match answer {
            Ok(Some(found)) => {
                self.stale.remove(&face);
                self.arrivals += 1;
                let serial = face.serial(self.arrivals);
                self.known
                    .insert(face, Known::Found(found, Some((now, serial))));
                true
            }
            Ok(None) => {
                self.known.insert(face.clone(), Known::Nothing(now));
                self.stale.remove(&face).is_some()
            }
            Err(_) => {
                self.failed.insert(face);
                false
            }
        }
    }

    /// Another mailbox, thread or search is shown.
    pub(super) fn new_view(&mut self, now: Instant) {
        self.waiting.clear();
        self.failed.clear();
        let not_stored = &mut self.not_stored;
        self.known.retain(|face, known| match known {
            Known::Nothing(at) if now.duration_since(*at) >= avatars::KEEP_NONE => {
                not_stored.remove(face);
                false
            }
            _ => true,
        });
        if self.known.len() > MOST_KNOWN {
            self.known.clear();
        }
        if self.not_stored.len() > MOST_KNOWN {
            self.not_stored.clear();
        }
        if self.stale.len() > MOST_KNOWN {
            self.stale.clear();
        }
    }

    /// A clear of the store began: nothing more is asked until it is done.
    fn clear_began(&mut self) {
        self.clearing += 1;
    }

    /// A clear of the store is done: what was known is forgotten and asked again.
    fn clear_done(&mut self) {
        self.clearing = self.clearing.saturating_sub(1);
        self.reset(&[]);
    }

    /// The sources changed (`enabled` are those on now): everything is asked again. Until
    /// then, a picture from a source still on stays.
    pub(super) fn reset(&mut self, enabled: &[Source]) {
        self.generation += 1;
        let mut stale = std::mem::take(&mut self.stale);
        for (face, known) in self.known.drain() {
            if let Known::Found(found, _) = known {
                stale.insert(face, found);
            }
        }
        stale.retain(|_, found| enabled.contains(&found.source));
        self.stale = stale;
        self.checking.clear();
        self.not_stored.clear();
        self.waiting.clear();
        self.asking.clear();
        self.failed.clear();
        self.noted.borrow_mut().clear();
    }
}

/// The sources in a new order: `id` moved to where `to` is.
pub(super) fn moved(
    sources: &[AvatarSourceSetting],
    id: &str,
    to: usize,
) -> Vec<AvatarSourceSetting> {
    let mut sources = sources.to_vec();
    if let Some(from) = sources.iter().position(|s| s.id == id) {
        let source = sources.remove(from);
        sources.insert(to.min(sources.len()), source);
    }
    sources
}

/// The sources with `id` turned on or off.
pub(super) fn flipped(sources: &[AvatarSourceSetting], id: &str) -> Vec<AvatarSourceSetting> {
    sources
        .iter()
        .map(|s| AvatarSourceSetting {
            id: s.id.clone(),
            enabled: s.enabled != (s.id == id),
        })
        .collect()
}

/// How a message is held, for its writer's picture (`accounts::Held`): the user's own copy,
/// or mail that arrived with the authenticity its provider found.
pub(super) fn held(own_copy: bool, authenticity: Authenticity) -> Held {
    if own_copy {
        Held::OwnCopy
    } else {
        Held::Received(authenticity)
    }
}

/// A picture to draw, and when it arrived (and the count naming its fade), if lately.
pub(super) type Shown = Option<(Arc<gpui::Image>, Option<(Instant, u64)>)>;

/// Whether two faces draw the same.
pub(super) fn same(a: &Shown, b: &Shown) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some((a, at)), Some((b, bt))) => Arc::ptr_eq(a, b) && at == bt,
        _ => false,
    }
}

/// Whether two rows of faces draw the same.
pub(super) fn all_same(a: &[Shown], b: &[Shown]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
}

/// An avatar: the picture when there is one, else the initials (a picture that just arrived
/// fades in over them).
pub(super) fn face_of(shown: Shown, tone: Tone, initials: &str, size: f32) -> AnyElement {
    let Some((image, arrived)) = shown else {
        return avatar(tone, initials, size).into_any_element();
    };
    // Framed as every avatar is (`ui::avatar`): a white hairline on its edge. The picture
    // is solid (laid onto white when it arrived, `on_white`) and cut to a circle; the
    // hairline is a ring drawn over it, not a border on its box, which would move it off
    // centre.
    let picture = div()
        .absolute()
        .inset_0()
        // Sized, not only placed by its edges: an image keeps its own size otherwise.
        .child(
            gpui::img(image)
                .absolute()
                .top_0()
                .left_0()
                .size(dp(size))
                .rounded_full(),
        )
        .child(crate::ui::avatar_ring(size));
    let fading = arrived
        .filter(|(at, _)| at.elapsed() < FADE)
        .filter(|_| !crate::system::reduces_motion());
    // The initials are under the picture only while it fades in over them.
    let Some((_, serial)) = fading else {
        return div()
            .relative()
            .flex_none()
            .size(dp(size))
            .child(picture)
            .into_any_element();
    };
    div()
        .relative()
        .flex_none()
        .size(dp(size))
        .child(avatar(tone, initials, size))
        .child(picture.with_animation(
            ("face", serial as usize),
            Animation::new(FADE).with_easing(ease_out_quint()),
            |d, delta| d.opacity(delta),
        ))
        .into_any_element()
}

impl Nimbra {
    /// What to draw for a person: their picture once known (asked for if not yet).
    pub(super) fn picture(&self, address: &str, authenticity: Authenticity) -> Shown {
        if authenticity == Authenticity::Unknown && !asks_unvouched(&self.settings.avatar_sources) {
            return None;
        }
        Face::new(address, authenticity).and_then(|face| self.pictures.image(&face))
    }

    /// The picture of the user's own account for mail from `address` held as `held`
    /// (`accounts::own_account`): only on their own copies, or on received mail that passed
    /// DMARC, so a forged "From: me" never wears it. From what is in memory alone: no network.
    pub(super) fn own_picture(&self, address: &str, held: Held) -> Shown {
        let account = nimbra_core::accounts::own_account(&self.settings.accounts, address, held)?;
        Some((self.photos.get(&account.id)?.clone(), None))
    }

    /// What to draw for whoever wrote a message held as `held`: their account's picture when
    /// it is one of the user's own (`own_picture`), else their sender picture.
    pub(super) fn picture_held(&self, address: &str, held: Held) -> Shown {
        let authenticity = match held {
            Held::Received(authenticity) => authenticity,
            // Someone else's address on the user's own copy (an alias that is no account):
            // nothing says more about it than about any other.
            Held::OwnCopy => Authenticity::Unknown,
        };
        self.own_picture(address, held)
            .or_else(|| self.picture(address, authenticity))
    }

    /// A person's avatar on mail that arrived: their picture when one is known (the user's
    /// own account's, for their own address on mail that passed), else their initials.
    pub(super) fn face(
        &self,
        address: &str,
        authenticity: Authenticity,
        tone: Tone,
        initials: &str,
        size: f32,
    ) -> AnyElement {
        self.face_held(address, Held::Received(authenticity), tone, initials, size)
    }

    /// The avatar of whoever wrote a message held as `held` (`picture_held`).
    pub(super) fn face_held(
        &self,
        address: &str,
        held: Held,
        tone: Tone,
        initials: &str,
        size: f32,
    ) -> AnyElement {
        face_of(self.picture_held(address, held), tone, initials, size)
    }

    /// The avatar of whoever a row is from, by the latest message's sender. `drafts`: the
    /// row is listed in Drafts, where everything is the user's own (with what waits in the
    /// outbox or to be sent later).
    pub(super) fn sender_avatar(&self, m: &Mail, drafts: bool, size: f32) -> AnyElement {
        // No one named (a draft with no recipients yet): no initials made from a stand-in
        // such as "Unknown sender".
        let initials = if m.names_someone() { &m.initials } else { "" };
        let address = if m.sender_address.trim().is_empty() {
            &m.header.from.address
        } else {
            &m.sender_address
        };
        let held = held(m.header.own_copy || drafts, m.authenticity);
        self.face_held(address, held, m.tone, initials, size)
    }

    /// What notifications look their senders' pictures up with, while they show at all.
    pub(super) fn notification_pictures(&self) -> Option<super::mailbox::NotificationPictures> {
        (self.settings.notifications && self.settings.notification_pictures)
            .then(|| (self.pictures.lookup(), self.settings.avatar_order()))
    }

    /// Whether the mailbox shown is Drafts (`sender_avatar`).
    pub(super) fn in_drafts(&self) -> bool {
        self.mailbox.base() == View::Drafts
    }

    /// Asks about the faces drawn and not known: the store, then the sources.
    pub(super) fn ask_pictures(&mut self, cx: &mut Context<Self>) {
        let check = self.pictures.plan();
        if !check.is_empty() {
            let sources = self.settings.avatar_order();
            let lookup = self.pictures.lookup.clone();
            let generation = self.pictures.generation;
            cx.spawn(async move |this, cx| {
                let answers = cx
                    .background_executor()
                    .spawn(async move {
                        check
                            .into_iter()
                            .map(|face| {
                                let found = lookup.stored(&sources, &face.request()).map(Found::of);
                                (face, found)
                            })
                            .collect::<Vec<_>>()
                    })
                    .await;
                this.update(cx, |this, cx| {
                    if this.pictures.stored(generation, answers) {
                        this.sync_suggestions(cx);
                        cx.notify();
                    }
                    this.ask_sources(cx);
                })
                .ok();
            })
            .detach();
        }
        self.ask_sources(cx);
    }

    /// Asks the sources about the faces waiting, up to `AT_ONCE` at a time.
    fn ask_sources(&mut self, cx: &mut Context<Self>) {
        let sources = self.settings.avatar_order();
        while let Some(face) = self.pictures.next() {
            let lookup = self.pictures.lookup.clone();
            let generation = self.pictures.generation;
            let sources = sources.clone();
            cx.spawn(async move |this, cx| {
                let request = face.request();
                let answer = cx
                    .background_executor()
                    .spawn(
                        async move { lookup.fetch(&sources, &request).map(|p| p.map(Found::of)) },
                    )
                    .await;
                this.update(cx, |this, cx| {
                    if this
                        .pictures
                        .answered(generation, face, answer, Instant::now())
                    {
                        this.sync_suggestions(cx);
                        cx.notify();
                    }
                    this.ask_sources(cx);
                })
                .ok();
            })
            .detach();
        }
    }

    /// Settings › Appearance › Profile Pictures: the sources, in order, each on or off. The
    /// pictures shown are asked for again at once.
    pub(super) fn set_avatar_sources(
        &mut self,
        sources: Vec<AvatarSourceSetting>,
        cx: &mut Context<Self>,
    ) {
        let gravatar_was = self.own_gravatar_on();
        self.settings.set_avatar_sources(&sources);
        self.save_settings(cx);
        self.pictures.reset(&self.settings.avatar_order());
        // Gravatar also answers for the user's own addresses: asked, or let go of, at once.
        if self.own_gravatar_on() != gravatar_was {
            self.reload_photos(cx);
        }
        cx.notify();
    }

    /// Forgets every picture, here and in the store (Settings › Privacy › Clear). What is
    /// shown is forgotten once the store is cleared, so nothing is kept again meanwhile.
    pub(super) fn clear_pictures(&mut self, cx: &mut Context<Self>) {
        self.pictures.clear_began();
        let lookup = self.pictures.lookup.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .spawn(async move { lookup.clear() })
                .await;
            this.update(cx, |this, cx| {
                this.pictures.clear_done();
                this.sync_suggestions(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(address: &str) -> Face {
        Face::new(address, Authenticity::Unknown).unwrap()
    }

    fn found(source: Source) -> Found {
        Found {
            image: Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, vec![1])),
            source,
        }
    }

    fn pictures() -> Pictures {
        Pictures::new(Arc::new(Sample(None)), None)
    }

    /// Draws `faces`, as a frame would, and sends the notes off.
    fn draw(p: &mut Pictures, faces: &[&Face]) -> Vec<Face> {
        for face in faces {
            p.image(face);
        }
        p.plan()
    }

    #[test]
    fn faces_are_one_per_address_and_never_for_failed_mail() {
        assert_eq!(face(" <Ana@Example.COM> "), face("ana@example.com"));
        assert!(Face::new("ana@example.com", Authenticity::Fail).is_none());
        for bad in ["", "ana", "@example.com", "ana@", "a na@example.com"] {
            assert!(Face::new(bad, Authenticity::Unknown).is_none(), "{bad}");
        }
        // Vouched for or not, a sender may be shown differently (a brand's logo needs a pass).
        assert_ne!(
            Face::new("ana@example.com", Authenticity::Pass),
            Some(face("ana@example.com"))
        );
    }

    #[test]
    fn a_face_drawn_twice_is_asked_about_once() {
        let mut p = pictures();
        let (ana, ben) = (face("ana@example.com"), face("ben@example.com"));
        assert_eq!(
            draw(&mut p, &[&ana, &ben, &ana]),
            vec![ana.clone(), ben.clone()]
        );
        // Drawn again while the store is being asked: nothing more.
        assert!(draw(&mut p, &[&ana, &ben]).is_empty());
    }

    #[test]
    fn the_store_is_asked_first_and_only_its_misses_go_to_the_sources() {
        let mut p = pictures();
        let (ana, ben) = (face("ana@example.com"), face("ben@example.com"));
        draw(&mut p, &[&ana, &ben]);
        let generation = p.generation;
        assert!(p.stored(
            generation,
            vec![
                (ana.clone(), Some(found(Source::Gravatar))),
                (ben.clone(), None)
            ]
        ));
        // Ana's comes from the store: drawn at once, without a fade.
        assert!(matches!(p.image(&ana), Some((_, None))));
        assert_eq!(p.next(), Some(ben.clone()));
        assert_eq!(p.next(), None);
    }

    #[test]
    fn no_more_than_four_are_asked_at_once() {
        let mut p = pictures();
        let faces: Vec<Face> = (0..6).map(|n| face(&format!("p{n}@example.com"))).collect();
        let checked = draw(&mut p, &faces.iter().collect::<Vec<_>>());
        let generation = p.generation;
        p.stored(generation, checked.into_iter().map(|f| (f, None)).collect());
        let out: Vec<Face> = std::iter::from_fn(|| p.next()).collect();
        assert_eq!(out, faces[..AT_ONCE]);
        let now = Instant::now();
        p.answered(generation, out[0].clone(), Ok(None), now);
        assert_eq!(p.next(), Some(faces[4].clone()));
        assert_eq!(p.next(), None);
    }

    #[test]
    fn a_picture_from_the_sources_fades_in_and_a_miss_is_kept_for_a_day() {
        let mut p = pictures();
        let (ana, ben) = (face("ana@example.com"), face("ben@example.com"));
        let checked = draw(&mut p, &[&ana, &ben]);
        let generation = p.generation;
        p.stored(generation, checked.into_iter().map(|f| (f, None)).collect());
        let (a, b) = (p.next().unwrap(), p.next().unwrap());
        let now = Instant::now();
        assert!(p.answered(generation, a, Ok(Some(found(Source::Gravatar))), now));
        assert!(!p.answered(generation, b, Ok(None), now));
        assert!(matches!(p.image(&ana), Some((_, Some(_)))));
        assert!(p.image(&ben).is_none());
        // A new view within the day: Ben's miss holds, and he is not asked again.
        p.new_view(now + Duration::from_secs(60));
        assert!(draw(&mut p, &[&ben]).is_empty());
        // A day later he is, from the store first.
        p.new_view(now + avatars::KEEP_NONE);
        assert_eq!(draw(&mut p, &[&ben]), vec![ben]);
    }

    #[test]
    fn a_failure_is_asked_again_in_the_next_view_and_not_before() {
        let mut p = pictures();
        let ana = face("ana@example.com");
        let checked = draw(&mut p, &[&ana]);
        let generation = p.generation;
        p.stored(generation, checked.into_iter().map(|f| (f, None)).collect());
        let asked = p.next().unwrap();
        p.answered(
            generation,
            asked,
            Err(anyhow::anyhow!("offline")),
            Instant::now(),
        );
        // Drawn every frame meanwhile: never asked again in a loop.
        assert!(draw(&mut p, &[&ana]).is_empty());
        assert_eq!(p.next(), None);
        p.new_view(Instant::now());
        // The store said no already: straight to the sources.
        assert!(draw(&mut p, &[&ana]).is_empty());
        assert_eq!(p.next(), Some(ana));
    }

    #[test]
    fn work_for_who_is_no_longer_shown_is_dropped() {
        let mut p = pictures();
        let faces: Vec<Face> = (0..6).map(|n| face(&format!("p{n}@example.com"))).collect();
        let checked = draw(&mut p, &faces.iter().collect::<Vec<_>>());
        let generation = p.generation;
        p.stored(generation, checked.into_iter().map(|f| (f, None)).collect());
        while p.next().is_some() {}
        // Another mailbox: of the two still waiting, only the one drawn there is asked.
        p.new_view(Instant::now());
        draw(&mut p, &[&faces[5]]);
        p.answered(generation, faces[0].clone(), Ok(None), Instant::now());
        assert_eq!(p.next(), Some(faces[5].clone()));
        assert_eq!(p.next(), None);
    }

    #[test]
    fn changed_sources_ask_again_keeping_pictures_from_sources_still_on() {
        let mut p = pictures();
        let (ana, ben) = (face("ana@example.com"), face("ben@example.com"));
        let checked = draw(&mut p, &[&ana, &ben]);
        let old = p.generation;
        p.stored(
            old,
            vec![
                (checked[0].clone(), Some(found(Source::Gravatar))),
                (checked[1].clone(), Some(found(Source::Website))),
            ],
        );
        p.reset(&[Source::Gravatar]);
        // Ana's still shows until asked again; Ben's source is off, so his initials do.
        assert!(matches!(p.image(&ana), Some((_, None))));
        assert!(p.image(&ben).is_none());
        // Answers to the old question are dropped.
        assert!(!p.stored(old, vec![(ben.clone(), Some(found(Source::Website)))]));
        assert!(p.image(&ben).is_none());
        assert_eq!(p.plan(), vec![ana, ben]);
    }

    #[test]
    fn questions_out_before_a_change_still_count_toward_four() {
        let mut p = pictures();
        let faces: Vec<Face> = (0..5).map(|n| face(&format!("p{n}@example.com"))).collect();
        let checked = draw(&mut p, &faces.iter().collect::<Vec<_>>());
        let old = p.generation;
        p.stored(old, checked.into_iter().map(|f| (f, None)).collect());
        while p.next().is_some() {}
        p.reset(&[]);
        let checked = draw(&mut p, &[&faces[4]]);
        p.stored(
            p.generation,
            checked.into_iter().map(|f| (f, None)).collect(),
        );
        assert_eq!(p.next(), None);
        assert!(!p.answered(old, faces[0].clone(), Ok(None), Instant::now()));
        assert_eq!(p.next(), Some(faces[4].clone()));
    }

    #[test]
    fn nothing_is_asked_while_the_store_is_cleared_and_all_is_asked_again_after() {
        let mut p = pictures();
        let (ana, ben) = (face("ana@example.com"), face("ben@example.com"));
        let checked = draw(&mut p, &[&ana]);
        let generation = p.generation;
        p.stored(
            generation,
            vec![(checked[0].clone(), Some(found(Source::Gravatar)))],
        );
        p.clear_began();
        // Ben, drawn meanwhile, waits; Ana's picture stays until the store is cleared.
        assert!(draw(&mut p, &[&ben]).is_empty());
        assert_eq!(p.next(), None);
        assert!(matches!(p.image(&ana), Some((_, None))));
        p.clear_done();
        assert!(p.image(&ana).is_none());
        assert_eq!(draw(&mut p, &[&ana, &ben]), vec![ana, ben]);
    }

    #[test]
    fn an_answer_asked_before_a_clear_is_dropped_once_it_is_done() {
        let mut p = pictures();
        let ana = face("ana@example.com");
        let checked = draw(&mut p, &[&ana]);
        let generation = p.generation;
        p.clear_began();
        p.clear_done();
        assert!(!p.stored(
            generation,
            vec![(checked[0].clone(), Some(found(Source::Gravatar)))]
        ));
        assert!(p.image(&ana).is_none());
    }

    #[test]
    fn a_lookup_asked_while_the_store_is_cleared_finds_nothing() {
        let gate = Arc::new(ClearGate::default());
        let running = gate.enter().unwrap();
        let (began, waiting) = std::sync::mpsc::channel();
        let clearing = {
            let gate = gate.clone();
            std::thread::spawn(move || {
                gate.clear(|| {});
                began.send(()).unwrap();
            })
        };
        while !gate.clearing.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        assert!(gate.enter().is_none());
        // The clear waits for the lookup that was already running.
        assert!(waiting.try_recv().is_err());
        drop(running);
        clearing.join().unwrap();
        assert!(gate.enter().is_some());
    }

    #[test]
    fn pictures_kept_across_a_change_of_sources_are_capped() {
        let mut p = pictures();
        for n in 0..=MOST_KNOWN {
            p.stale
                .insert(face(&format!("p{n}@example.com")), found(Source::Gravatar));
        }
        p.new_view(Instant::now());
        assert!(p.stale.is_empty());
    }

    #[test]
    fn rows_of_faces_are_the_same_only_with_the_same_pictures() {
        let picture: Shown = Some((found(Source::Gravatar).image, None));
        let other: Shown = Some((found(Source::Gravatar).image, None));
        assert!(all_same(&[picture.clone(), None], &[picture.clone(), None]));
        assert!(!all_same(
            &[picture.clone(), None],
            &[picture.clone(), other]
        ));
        assert!(!all_same(&[picture], &[]));
    }

    /// A PNG of `pixels` (RGBA, `side` × `side`).
    fn png(side: u32, pixels: &[[u8; 4]]) -> Vec<u8> {
        let flat: Vec<u8> = pixels.iter().flatten().copied().collect();
        let picture = image::RgbaImage::from_raw(side, side, flat).unwrap();
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(picture)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        png
    }

    #[test]
    fn see_through_pictures_are_laid_onto_white() {
        // Clear, half-clear blue, solid black, solid red.
        let laid = on_white(&png(
            2,
            &[
                [0, 0, 0, 0],
                [0, 0, 255, 128],
                [0, 0, 0, 255],
                [255, 0, 0, 255],
            ],
        ))
        .unwrap();
        let laid = image::load_from_memory(&laid).unwrap().to_rgba8();
        let at = |x, y| laid.get_pixel(x, y).0;
        assert_eq!(at(0, 0), [255, 255, 255, 255]);
        assert_eq!(at(1, 0), [127, 127, 255, 255]);
        assert_eq!(at(0, 1), [0, 0, 0, 255]);
        assert_eq!(at(1, 1), [255, 0, 0, 255]);
    }

    #[test]
    fn solid_and_unreadable_pictures_are_drawn_as_they_came() {
        assert_eq!(on_white(&png(1, &[[10, 20, 30, 255]])), None);
        assert_eq!(on_white(b"not a picture"), None);
    }

    #[test]
    fn only_the_users_own_copies_are_held_as_their_own() {
        assert_eq!(held(true, Authenticity::Unknown), Held::OwnCopy);
        assert_eq!(held(true, Authenticity::Fail), Held::OwnCopy);
        assert_eq!(
            held(false, Authenticity::Pass),
            Held::Received(Authenticity::Pass)
        );
        // Mail that arrived wears the user's picture only once it passed.
        assert!(!held(false, Authenticity::Unknown).vouched_for());
        assert!(held(false, Authenticity::Pass).vouched_for());
    }

    #[test]
    fn sources_move_and_flip() {
        let all = nimbra_core::avatars::normalize(&[]);
        let ids = |s: &[AvatarSourceSetting]| s.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        assert_eq!(
            ids(&moved(&all, "website", 0)),
            ["website", "apple", "business", "gravatar"]
        );
        assert_eq!(
            ids(&moved(&all, "business", 9)),
            ["apple", "gravatar", "website", "business"]
        );
        assert_eq!(ids(&moved(&all, "nothing", 0)), ids(&all));
        let flipped = flipped(&all, "gravatar");
        assert_eq!(
            flipped.iter().map(|s| s.enabled).collect::<Vec<_>>(),
            all.iter()
                .map(|s| s.enabled != (s.id == "gravatar"))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_new_user_has_only_apple_contacts_and_business_logos_on() {
        let all = nimbra_core::avatars::normalize(&[]);
        let on: Vec<&str> = all
            .iter()
            .filter(|s| s.enabled)
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(on, ["apple", "business"]);
        assert_eq!(all.len(), Source::ALL.len());
    }

    #[test]
    fn mail_its_provider_said_nothing_of_is_asked_of_all_but_brand_logos() {
        let all = |enabled| {
            Source::ALL
                .iter()
                .map(|s| AvatarSourceSetting {
                    id: s.id().to_string(),
                    enabled,
                })
                .collect::<Vec<_>>()
        };
        assert!(asks_unvouched(&all(true)));
        assert!(!asks_unvouched(&all(false)));
        assert_eq!(
            Source::ALL.map(needs_pass),
            [false, true, false, false],
            "Brand logos alone need a pass"
        );
        // An id this version does not know is never a source.
        let unknown = [AvatarSourceSetting {
            id: "elsewhere".into(),
            enabled: true,
        }];
        assert!(!asks_unvouched(&unknown));
    }

    #[test]
    fn the_store_is_opened_once_and_a_refusal_is_kept() {
        let (slot, opening) = (Mutex::new(None), Mutex::new(()));
        let mut opens = 0;
        let mut open = |answer: Result<u32, ()>| {
            once_opened(&slot, &opening, || {
                opens += 1;
                answer
            })
        };
        assert_eq!(open(Ok(7)), Some(7));
        assert_eq!(open(Ok(8)), Some(7));
        assert_eq!(opens, 1);

        let (slot, opening) = (Mutex::new(None), Mutex::new(()));
        assert_eq!(once_opened(&slot, &opening, || Err::<u32, ()>(())), None);
        assert_eq!(once_opened(&slot, &opening, || Ok::<u32, ()>(9)), None);
        // Cleared (as Clear does): opened again.
        *slot.lock().unwrap() = None;
        assert_eq!(once_opened(&slot, &opening, || Ok::<u32, ()>(9)), Some(9));
    }

    #[test]
    fn many_asking_at_once_open_the_store_once() {
        let slot = Arc::new(Mutex::new(None));
        let opening = Arc::new(Mutex::new(()));
        let opens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let (slot, opening, opens) = (slot.clone(), opening.clone(), opens.clone());
                std::thread::spawn(move || {
                    once_opened(&slot, &opening, || {
                        opens.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(20));
                        Ok::<u32, ()>(1)
                    })
                })
            })
            .collect();
        for thread in threads {
            assert_eq!(thread.join().unwrap(), Some(1));
        }
        assert_eq!(opens.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn sample_pictures_follow_the_sources_and_their_rules() {
        let folder = std::env::temp_dir().join(format!("nimbra-pictures-{}", std::process::id()));
        for source in ["business", "gravatar"] {
            std::fs::create_dir_all(folder.join(source)).unwrap();
            std::fs::write(folder.join(source).join("hi@shop.example.png"), source).unwrap();
        }
        let sample = Sample(Some(folder.clone()));
        let ask = |authenticity, sources: &[Source]| {
            let request = AvatarRequest {
                address: "Hi@Shop.example".into(),
                authenticity,
                pixels: PIXELS,
            };
            sample.stored(sources, &request).map(|p| p.source)
        };
        let both = [Source::Business, Source::Gravatar];
        assert_eq!(ask(Authenticity::Pass, &both), Some(Source::Business));
        // Unverified: past the brand logo to Gravatar.
        assert_eq!(ask(Authenticity::Unknown, &both), Some(Source::Gravatar));
        assert_eq!(ask(Authenticity::Fail, &both), None);
        assert_eq!(ask(Authenticity::Pass, &[]), None);
        let outside = AvatarRequest {
            address: "../gravatar/hi@shop.example".into(),
            authenticity: Authenticity::Pass,
            pixels: PIXELS,
        };
        assert!(sample.stored(&[Source::Gravatar], &outside).is_none());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
