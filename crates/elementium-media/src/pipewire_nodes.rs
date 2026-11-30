//! Enumerate `PipeWire` video sources.
//!
//! On a modern Linux desktop `PipeWire` owns the camera: it opens the `V4L2` device and
//! hands frames out to clients. A process that tries to open `/dev/videoN` itself gets
//! `EBUSY`, which is exactly what happens here -- `/dev/video3` is held by the `pipewire`
//! daemon, so every direct capture attempt fails with "Device or resource busy" while the
//! camera is in perfect working order.
//!
//! `V4L2` enumeration is also misleading in a way that matters: a UVC camera exposes a
//! second device node for metadata, which enumerates as a camera but has no usable format.
//! `PipeWire` only advertises real sources, so the list it gives is the list a user would
//! recognise.
//!
//! This module also enumerates audio sources suitable for *share audio* -- the sound of a
//! shared screen or application, as distinct from the microphone. Two `media.class` values
//! matter: `Audio/Sink`, a device sink whose monitor carries the whole desktop mix, and
//! `Stream/Output/Audio`, one application's own playback. Confirmed against a real `pw-dump`
//! on this machine (see [`AudioSourceClass`]) rather than assumed from documentation.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A video source `PipeWire` is offering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipewireVideoSource {
    /// Global id, used to connect a stream to this node.
    pub node_id: u32,
    /// Stable machine name, e.g. `v4l2_input.pci-0000_15_00.0-usb-0_1.1_1.0`.
    pub name: String,
    /// Human-readable name, e.g. `OBSBOT Tiny 2 Lite (V4L2)`.
    pub description: String,
    /// Backing device path when the source is a `V4L2` device, for correlating with the
    /// `V4L2` enumeration this replaces.
    pub device_path: Option<String>,
}

/// Errors from talking to `PipeWire`.
///
/// `Init`/`Connect` now carry the real [`pipewire::Error`] rather than its rendered message.
/// `SpawnThread` and `StreamSetup` are new: the stream-opening paths (`pipewire_audio`,
/// `pipewire_capture`) used to fold "the OS refused to spawn our background thread" and "the
/// `PipeWire` connection failed" into these same two variants under a stringified message --
/// two failures with nothing in common (one never touches `PipeWire` at all) sharing a name.
#[derive(Debug, thiserror::Error)]
pub enum PipewireError {
    #[error("PipeWire initialisation failed: {0}")]
    Init(#[source] pipewire::Error),
    #[error("PipeWire connection failed: {0}")]
    Connect(#[source] pipewire::Error),
    /// Enumeration ran but its result cannot be trusted.
    ///
    /// Distinct from an empty list, which is a legitimate answer meaning the machine has no
    /// such device. This says we do not know, and a caller that shows "no devices" for it
    /// would be reporting a fact it does not have. No `#[source]`: a poisoned `Mutex` lock
    /// carries a `PoisonError` that borrows the guard and cannot outlive this function, so
    /// there is nothing to attach as a source -- `kind` (a label, not a cause) is the whole
    /// fact available here.
    #[error(
        "PipeWire enumeration failed: the {kind} enumeration thread panicked; the list is unknown"
    )]
    Enumerate { kind: &'static str },
    /// The OS refused to spawn the background thread that owns a `PipeWire` stream
    /// connection. Not a `PipeWire` failure at all -- nothing PipeWire-related has run yet.
    #[error("failed to spawn PipeWire stream thread: {0}")]
    SpawnThread(#[source] std::io::Error),
    /// The stream-connect thread reported (or timed out reporting) whether its connection to
    /// `PipeWire` succeeded.
    ///
    /// The underlying [`pipewire::Error`] cannot cross the `mpsc` channel back to the caller
    /// (it is produced deep inside a `PipeWire` callback on the stream thread and is not moved
    /// across threads by this crate's channel plumbing), so it is logged with
    /// `tracing::error!` where it actually occurs and only its rendered message travels here
    /// -- along with the timeout case below, which has no underlying error type to wrap at
    /// all. `reason` is genuinely the whole fact available at this call site, not a
    /// stand-in for a cause that could have been preserved.
    #[error("PipeWire stream setup failed: {reason}")]
    StreamSetup { reason: String },
}

/// How long to let the registry settle before returning what it announced.
///
/// `PipeWire` announces existing globals asynchronously after a client connects, with no
/// "that's all of them" event, so enumeration is inherently "collect for a moment". Short
/// enough not to be felt in a device picker, long enough for a local daemon to reply.
const ENUMERATION_SETTLE: Duration = Duration::from_millis(300);

/// Upper bound on audio enumeration if a core sync reply never comes. Longer than the
/// settle time above because it is a deadline, not a wait: healthy runs finish on the sync.
const AUDIO_ENUMERATION_DEADLINE: Duration = Duration::from_secs(2);

/// List every video source `PipeWire` currently offers.
///
/// # Errors
///
/// Returns [`PipewireError`] if the `PipeWire` library cannot be initialised or no
/// connection to the daemon can be made (e.g. it is not running).
pub fn list_video_sources() -> Result<Vec<PipewireVideoSource>, PipewireError> {
    pipewire::init();

    let mainloop = pipewire::main_loop::MainLoopRc::new(None).map_err(PipewireError::Init)?;
    let context =
        pipewire::context::ContextRc::new(&mainloop, None).map_err(PipewireError::Init)?;
    let core = context.connect_rc(None).map_err(PipewireError::Connect)?;
    let registry = core.get_registry_rc().map_err(PipewireError::Connect)?;

    let found: Arc<Mutex<Vec<PipewireVideoSource>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&found);

    let _listener = registry
        .add_listener_local()
        .global(move |global| {
            if let Some(source) = video_source_from_global(global)
                && let Ok(mut list) = sink.lock()
            {
                list.push(source);
            }
        })
        .register();

    // Run the loop briefly rather than blocking forever: there is no completion event.
    let timer_loop = mainloop.clone();
    let timer = mainloop.loop_().add_timer(move |_| {
        timer_loop.quit();
    });
    if let Err(e) = timer
        .update_timer(Some(ENUMERATION_SETTLE), None)
        .into_result()
    {
        // Not arming this timer means nothing will ever call `quit()`: the mainloop below
        // spins forever with no source of the "settle period is over" event it's waiting
        // for, rather than a bounded enumeration returning an empty or partial list. Logged
        // rather than propagated: the mainloop still has to run so `register()`'s listener
        // can be given a chance, and a timer that fails to arm is rare enough that failing
        // the whole enumeration over it would be a worse outcome than a one-off hang.
        tracing::error!(
            error = %e,
            "failed to arm the enumeration settle timer; this call may hang instead of \
             returning"
        );
    }
    mainloop.run();

    // A poisoned lock is reported, not folded into "no sources". The two are opposite
    // situations that reach the same caller: an empty list means the machine has no camera,
    // which a UI shows as "no devices"; a poisoned lock means the enumeration thread panicked
    // and we know nothing, which a UI would then show as "no devices" too. One of those is
    // a fact about the machine and the other is a bug in here.
    let mut sources = match found.lock() {
        Ok(list) => list.clone(),
        Err(_) => {
            return Err(PipewireError::Enumerate { kind: "video" });
        }
    };
    // Real capture devices first. The order here is the order the page is offered devices in
    // and the order capture falls back through, and a `v4l2loopback` with nothing feeding it
    // was sorting ahead of the only real camera on this machine: the page then asked for it
    // by `deviceId: {exact: ...}`, and every call paid the full ten-second first-frame
    // timeout before falling through to the camera that works. Stable, so two real cameras
    // keep the order `PipeWire` gave them.
    sources.sort_by_key(|s| u8::from(is_virtual_device(&s.name, s.device_path.as_deref())));

    tracing::info!(count = sources.len(), "PipeWire video sources enumerated");
    for s in &sources {
        tracing::info!(
            node_id = s.node_id,
            name = %s.name,
            description = %s.description,
            device_path = s.device_path.as_deref().unwrap_or("-"),
            "PipeWire video source"
        );
    }
    Ok(sources)
}

/// Interpret a registry global as a video source, or `None` if it is something else.
///
/// Split out and given its own properties type so the filtering rule is testable without a
/// running `PipeWire` daemon.
fn video_source_from_global(
    global: &pipewire::registry::GlobalObject<&pipewire::spa::utils::dict::DictRef>,
) -> Option<PipewireVideoSource> {
    let props = global.props?;
    let media_class = props.get("media.class")?;
    if !is_video_source_class(media_class) {
        return None;
    }
    Some(PipewireVideoSource {
        node_id: global.id,
        name: props.get("node.name").unwrap_or_default().to_owned(),
        description: props
            .get("node.description")
            .or_else(|| props.get("node.nick"))
            .unwrap_or_default()
            .to_owned(),
        device_path: props
            .get("api.v4l2.path")
            .or_else(|| props.get("device.path"))
            .map(str::to_owned),
    })
}

/// Whether a node names a kernel *virtual* video device rather than a real capture device.
///
/// `v4l2loopback` and friends appear under `/sys/devices/virtual/video4linux/`, which
/// `PipeWire` renders into the node name -- `v4l2_input._sys_devices_virtual_video4linux_video11`
/// against a real camera's `v4l2_input.pci-0000_15_00.0-usb-0_1.1_1.0`. That substring is the
/// only signal available here: a loopback advertises the same `media.class` and the same
/// formats as a camera, and reports no `api.v4l2.path` at all.
///
/// Used to *rank*, never to filter. A loopback with something feeding it is a legitimate
/// camera -- OBS's virtual camera is exactly that -- and removing it would take away a device
/// people deliberately use.
#[must_use]
pub fn is_virtual_device(name: &str, device_path: Option<&str>) -> bool {
    let path_is_virtual = device_path.is_some_and(|p| p.contains("/devices/virtual/"));
    path_is_virtual || name.contains("_devices_virtual_") || name.contains("/devices/virtual/")
}

/// Whether a `media.class` names something that produces video frames.
///
/// `Video/Source` is a camera. `Video/Source/Virtual` covers screen-capture and virtual
/// cameras, which are equally valid sources -- the OBS virtual camera on this machine is
/// one. Sinks and audio classes are not.
#[must_use]
pub fn is_video_source_class(media_class: &str) -> bool {
    media_class == "Video/Source" || media_class.starts_with("Video/Source/")
}

/// A `PipeWire` audio node offered as a possible source of *share audio*: the sound of a
/// shared screen or application, captured separately from the microphone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipewireAudioSource {
    /// Global id, used to connect a stream to this node.
    pub node_id: u32,
    /// Stable machine name, e.g. `alsa_output.pci-0000_00_1f.3.analog-stereo` or `Zen`.
    pub name: String,
    /// Human-readable name, when the node advertises one. Application streams commonly do
    /// not -- `node.description` was empty for every `Stream/Output/Audio` node observed on
    /// this machine, leaving `name` (the browser's own `node.name`, e.g. `Zen`) as the only
    /// human-legible label.
    pub description: String,
    /// Which relationship this node has to the audio graph, and so how it must be captured.
    pub class: AudioSourceClass,
    /// `object.serial`: unlike `node_id` it is never reused, so it keys a node across its
    /// whole life. 0 when the node did not report one.
    pub serial: u64,
    /// `media.name`, which a browser sets to the tab title. Empty when absent. Only the
    /// node's info props carry it, not its registry global.
    pub media_name: String,
    /// `application.name`, empty when absent.
    pub application_name: String,
    /// `application.process.id`, read from the node's info props (the registry global omits
    /// it). Absent on sinks and on native/ALSA clients, which have `client_pid` instead.
    pub application_pid: Option<u32>,
    /// `pipewire.sec.pid` of the client that owns the node. `None` for `pipewire-pulse`
    /// clients: there the client is the pulse daemon, not the application.
    pub client_pid: Option<u32>,
    /// A virtual node (`node.virtual`) or one half of a filter (`node.link-group`), such as an
    /// effect chain's output stream. It carries other nodes' audio, our own playback included.
    pub virtual_output: bool,
    /// The node is running: `PipeWire` is moving audio through it. A browser tab's stream is
    /// suspended or idle while the tab is paused and running while it plays, even when what it
    /// plays is silent.
    pub running: bool,
}

/// Which relationship a `PipeWire` audio node has to the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSourceClass {
    /// `Audio/Sink`: a device sink. Not itself readable -- capturing it means capturing its
    /// *monitor*, which mirrors the whole mix being played to it.
    Sink,
    /// `Stream/Output/Audio`: one running application's own playback.
    AppStream,
}

impl AudioSourceClass {
    /// Map a `media.class` string onto a share-audio source category, or `None` if it names
    /// something else -- a microphone (`Audio/Source`), a capture-side stream
    /// (`Stream/Input/Audio`, which is what something *recording* looks like, not what is
    /// playing), or an unrelated class entirely.
    #[must_use]
    pub fn from_media_class(media_class: &str) -> Option<Self> {
        match media_class {
            "Audio/Sink" => Some(Self::Sink),
            "Stream/Output/Audio" => Some(Self::AppStream),
            _ => None,
        }
    }
}

/// List every `PipeWire` audio node suitable as a share-audio source: device sinks (captured
/// via their monitor) and individual application playback streams.
///
/// # Errors
///
/// Returns [`PipewireError`] if the `PipeWire` library cannot be initialised or no
/// connection to the daemon can be made.
pub fn list_audio_sources() -> Result<Vec<PipewireAudioSource>, PipewireError> {
    pipewire::init();

    let mainloop = pipewire::main_loop::MainLoopRc::new(None).map_err(PipewireError::Init)?;
    let context =
        pipewire::context::ContextRc::new(&mainloop, None).map_err(PipewireError::Init)?;
    let core = context.connect_rc(None).map_err(PipewireError::Connect)?;
    let registry = core.get_registry_rc().map_err(PipewireError::Connect)?;

    let globals: Rc<RefCell<AudioGlobals>> = Rc::default();
    let sink = Rc::clone(&globals);

    let _listener = registry
        .add_listener_local()
        .global(move |global| sink.borrow_mut().record(global))
        .register();

    // Fallback bound only: the syncs below normally end the wait well before it fires.
    let timed_out = Rc::new(Cell::new(false));
    let timer_flag = Rc::clone(&timed_out);
    let timer_loop = mainloop.clone();
    let timer = mainloop.loop_().add_timer(move |_| {
        timer_flag.set(true);
        timer_loop.quit();
    });
    if let Err(e) = timer
        .update_timer(Some(AUDIO_ENUMERATION_DEADLINE), None)
        .into_result()
    {
        // Without the timer a lost sync reply would hang the mainloop forever; logged rather
        // than propagated because the syncs still end the wait on a healthy daemon.
        tracing::error!(
            error = %e,
            "failed to arm the enumeration deadline timer; this call may hang instead of \
             returning"
        );
    }

    // Round trip 1: once it is answered every existing global has been announced, so the
    // node globals are known and can be bound.
    run_until_synced(&mainloop, &core, &timed_out)?;

    // Round trip 2: node info props (`application.process.id`, `media.name`) only arrive as
    // events on a bound node proxy, so wait for those after binding.
    let bound = bind_audio_nodes(&registry, &globals);
    run_until_synced(&mainloop, &core, &timed_out)?;
    drop(bound);

    let sources = globals.borrow().assemble();
    // Debug, not info: "follow active tab" lists the graph every second.
    tracing::debug!(count = sources.len(), "PipeWire audio sources enumerated");
    for s in &sources {
        tracing::debug!(
            node_id = s.node_id,
            serial = s.serial,
            name = %s.name,
            description = %s.description,
            class = ?s.class,
            application_pid = s.application_pid,
            client_pid = s.client_pid,
            virtual_output = s.virtual_output,
            running = s.running,
            "PipeWire audio source"
        );
    }
    Ok(sources)
}

type Props = HashMap<String, String>;

/// Everything gathered from the registry and node info events, mapped by
/// [`audio_source_from_props`] only after the loop has finished.
#[derive(Default)]
struct AudioGlobals {
    /// Audio node globals in announcement order: id, owned global props.
    nodes: Vec<(u32, Props)>,
    /// Client global id -> `pipewire.sec.pid`.
    client_pids: HashMap<u32, u32>,
    /// Node id -> info props, filled by the bound node proxies.
    infos: HashMap<u32, Props>,
    /// Ids of the nodes whose last info event said they were running.
    running: HashSet<u32>,
}

impl AudioGlobals {
    fn record(
        &mut self,
        global: &pipewire::registry::GlobalObject<&pipewire::spa::utils::dict::DictRef>,
    ) {
        let Some(props) = global.props else { return };
        match global.type_ {
            pipewire::types::ObjectType::Node => {
                let wanted = props
                    .get("media.class")
                    .and_then(AudioSourceClass::from_media_class)
                    .is_some();
                if wanted {
                    self.nodes.push((global.id, dict_to_props(props)));
                }
            }
            pipewire::types::ObjectType::Client => {
                if let Some(pid) = props.get("pipewire.sec.pid").and_then(|p| p.parse().ok()) {
                    self.client_pids.insert(global.id, pid);
                }
            }
            _ => {}
        }
    }

    fn assemble(&self) -> Vec<PipewireAudioSource> {
        self.nodes
            .iter()
            .filter_map(|(id, global)| {
                let info = self.infos.get(id);
                let sec_pid = node_client_id(global, info)
                    .and_then(|client| self.client_pids.get(&client).copied());
                let source = audio_source_from_props(*id, global, info, sec_pid)?;
                Some(PipewireAudioSource {
                    running: self.running.contains(id),
                    ..source
                })
            })
            .collect()
    }
}

fn dict_to_props(dict: &pipewire::spa::utils::dict::DictRef) -> Props {
    dict.iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

/// Send a core sync and run the mainloop until its reply (or the deadline) arrives.
fn run_until_synced(
    mainloop: &pipewire::main_loop::MainLoopRc,
    core: &pipewire::core::CoreRc,
    timed_out: &Rc<Cell<bool>>,
) -> Result<(), PipewireError> {
    let pending = core.sync(0).map_err(|e| {
        tracing::error!(error = %e, "PipeWire core sync failed");
        PipewireError::Enumerate { kind: "audio" }
    })?;
    let done = Rc::new(Cell::new(false));
    let done_flag = Rc::clone(&done);
    let quit_loop = mainloop.clone();
    let _core_listener = core
        .add_listener_local()
        .done(move |id, seq| {
            if id == pipewire::core::PW_ID_CORE && seq == pending {
                done_flag.set(true);
                quit_loop.quit();
            }
        })
        .register();
    while !done.get() && !timed_out.get() {
        mainloop.run();
    }
    Ok(())
}

/// Bind every recorded audio node and listen for its info props. The returned proxies and
/// listeners must stay alive until the info events have arrived.
fn bind_audio_nodes(
    registry: &pipewire::registry::RegistryRc,
    globals: &Rc<RefCell<AudioGlobals>>,
) -> Vec<(pipewire::node::Node, pipewire::node::NodeListener)> {
    let ids: Vec<u32> = globals.borrow().nodes.iter().map(|(id, _)| *id).collect();
    let mut bound = Vec::new();
    for id in ids {
        let global = pipewire::registry::GlobalObject::<&pipewire::spa::utils::dict::DictRef> {
            id,
            permissions: pipewire::permissions::PermissionFlags::empty(),
            type_: pipewire::types::ObjectType::Node,
            version: 0, // unused: `bind` takes the client version from `type_`
            props: None,
        };
        let node = match registry.bind::<pipewire::node::Node, _>(&global) {
            Ok(node) => node,
            Err(e) => {
                tracing::warn!(node_id = id, error = %e, "failed to bind PipeWire node");
                continue;
            }
        };
        let sink = Rc::clone(globals);
        let listener = node
            .add_listener_local()
            .info(move |info| {
                let mut globals = sink.borrow_mut();
                if matches!(info.state(), pipewire::node::NodeState::Running) {
                    globals.running.insert(id);
                } else {
                    globals.running.remove(&id);
                }
                if let Some(props) = info.props() {
                    globals.infos.insert(id, dict_to_props(props));
                }
            })
            .register();
        bound.push((node, listener));
    }
    bound
}

/// Look a key up in the node's info props first, then its registry global.
fn node_prop<'a>(global: &'a Props, info: Option<&'a Props>, key: &str) -> Option<&'a str> {
    info.and_then(|i| i.get(key))
        .or_else(|| global.get(key))
        .map(String::as_str)
}

/// The id of the client global that owns a node, from `client.id`.
fn node_client_id(global: &Props, info: Option<&Props>) -> Option<u32> {
    node_prop(global, info, "client.id").and_then(|id| id.parse().ok())
}

/// Build a share-audio source from a node's props, or `None` if it is not one.
///
/// `client_sec_pid` is the `pipewire.sec.pid` of the node's owning client; it is dropped for
/// `pipewire-pulse` clients because that pid is the pulse daemon's, not the application's.
fn audio_source_from_props(
    id: u32,
    global: &Props,
    info: Option<&Props>,
    client_sec_pid: Option<u32>,
) -> Option<PipewireAudioSource> {
    let get = |key| node_prop(global, info, key);
    let class = AudioSourceClass::from_media_class(get("media.class")?)?;
    let owned = |key| get(key).unwrap_or_default().to_owned();
    let via_pulse = get("client.api") == Some("pipewire-pulse");
    Some(PipewireAudioSource {
        node_id: id,
        name: owned("node.name"),
        description: get("node.description")
            .or_else(|| get("node.nick"))
            .unwrap_or_default()
            .to_owned(),
        class,
        serial: get("object.serial")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0),
        media_name: owned("media.name"),
        application_name: owned("application.name"),
        application_pid: get("application.process.id").and_then(|p| p.parse().ok()),
        client_pid: if via_pulse { None } else { client_sec_pid },
        virtual_output: get("node.virtual") == Some("true") || get("node.link-group").is_some(),
        running: false,
    })
}

#[cfg(test)]
mod tests {
    use super::{AudioSourceClass, is_video_source_class};

    #[test]
    fn recognises_camera_and_virtual_video_sources() {
        assert!(is_video_source_class("Video/Source"));
        assert!(is_video_source_class("Video/Source/Virtual"));
    }

    #[test]
    fn rejects_sinks_and_audio() {
        assert!(!is_video_source_class("Video/Sink"));
        assert!(!is_video_source_class("Audio/Source"));
        assert!(!is_video_source_class("Audio/Sink"));
        assert!(!is_video_source_class("Stream/Output/Audio"));
        assert!(!is_video_source_class(""));
    }

    /// `Video/Source` must not match by prefix alone, or `Video/SourceSomething` would be
    /// accepted as a source class it is not.
    #[test]
    fn requires_a_separator_before_a_subclass() {
        assert!(!is_video_source_class("Video/SourceLike"));
    }

    /// The two classes confirmed against a real `pw-dump` on this machine: `Audio/Sink`
    /// nodes (e.g. `alsa_output...analog-stereo`) and `Stream/Output/Audio` nodes for
    /// individual applications (e.g. a browser tab named `Zen`, or `OBS: Game Audio`).
    #[test]
    fn recognises_sinks_and_app_streams() {
        assert_eq!(
            AudioSourceClass::from_media_class("Audio/Sink"),
            Some(AudioSourceClass::Sink)
        );
        assert_eq!(
            AudioSourceClass::from_media_class("Stream/Output/Audio"),
            Some(AudioSourceClass::AppStream)
        );
    }

    /// The microphone and anything actively *recording* must not be offered as a share-audio
    /// source: `Audio/Source` is a microphone, and `Stream/Input/Audio` is something
    /// consuming audio (as `pw-dump` showed OBS's own capture streams doing), not producing
    /// it.
    #[test]
    fn rejects_microphones_and_recording_streams() {
        assert_eq!(AudioSourceClass::from_media_class("Audio/Source"), None);
        assert_eq!(
            AudioSourceClass::from_media_class("Stream/Input/Audio"),
            None
        );
        assert_eq!(AudioSourceClass::from_media_class("Video/Source"), None);
        assert_eq!(AudioSourceClass::from_media_class(""), None);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // test fixtures always map to a source
mod audio_props_tests {
    use super::{AudioGlobals, AudioSourceClass, Props, audio_source_from_props, node_client_id};

    fn props(pairs: &[(&str, &str)]) -> Props {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn stream_global() -> Props {
        props(&[
            ("media.class", "Stream/Output/Audio"),
            ("node.name", "Browser"),
            ("object.serial", "77"),
            ("client.id", "50"),
        ])
    }

    #[test]
    fn pid_media_name_and_app_name_come_from_info_props() {
        let info = props(&[
            ("application.process.id", "4242"),
            ("media.name", "Example tab"),
            ("application.name", "Browser"),
        ]);
        let s = audio_source_from_props(9, &stream_global(), Some(&info), None).unwrap();
        assert_eq!(s.class, AudioSourceClass::AppStream);
        assert_eq!(s.application_pid, Some(4242));
        assert_eq!(s.media_name, "Example tab");
        assert_eq!(s.application_name, "Browser");
        assert_eq!(s.serial, 77);
    }

    #[test]
    fn without_info_the_info_only_fields_are_empty() {
        let s = audio_source_from_props(9, &stream_global(), None, None).unwrap();
        assert_eq!(s.application_pid, None);
        assert_eq!(s.media_name, "");
    }

    #[test]
    fn a_pulse_clients_sec_pid_is_ignored() {
        let info = props(&[("client.api", "pipewire-pulse")]);
        let s = audio_source_from_props(9, &stream_global(), Some(&info), Some(900)).unwrap();
        assert_eq!(s.client_pid, None);
    }

    #[test]
    fn a_native_clients_sec_pid_is_used() {
        let info = props(&[("client.api", "alsa")]);
        let s = audio_source_from_props(9, &stream_global(), Some(&info), Some(900)).unwrap();
        assert_eq!(s.client_pid, Some(900));
        let s = audio_source_from_props(9, &stream_global(), None, Some(901)).unwrap();
        assert_eq!(s.client_pid, Some(901));
    }

    #[test]
    fn a_missing_or_unparsable_serial_is_zero() {
        let mut g = stream_global();
        g.remove("object.serial");
        let s = audio_source_from_props(9, &g, None, None).unwrap();
        assert_eq!(s.serial, 0);
        g.insert("object.serial".to_owned(), "nope".to_owned());
        let s = audio_source_from_props(9, &g, None, None).unwrap();
        assert_eq!(s.serial, 0);
    }

    #[test]
    fn only_nodes_reported_running_are_running() {
        let mut globals = AudioGlobals::default();
        globals.nodes.push((9, stream_global()));
        globals.nodes.push((10, stream_global()));
        globals.running.insert(10);
        let running: Vec<_> = globals
            .assemble()
            .iter()
            .map(|s| (s.node_id, s.running))
            .collect();
        assert_eq!(running, [(9, false), (10, true)]);
    }

    #[test]
    fn an_application_stream_is_not_a_virtual_output() {
        let s = audio_source_from_props(9, &stream_global(), None, None).unwrap();
        assert!(!s.virtual_output);
    }

    #[test]
    fn a_virtual_node_or_a_filter_half_is_a_virtual_output() {
        let mut g = stream_global();
        g.insert("node.virtual".to_owned(), "true".to_owned());
        assert!(
            audio_source_from_props(9, &g, None, None)
                .unwrap()
                .virtual_output
        );
        let mut g = stream_global();
        g.insert("node.link-group".to_owned(), "filter-chain-1-2".to_owned());
        assert!(
            audio_source_from_props(9, &g, None, None)
                .unwrap()
                .virtual_output
        );
    }

    #[test]
    fn non_audio_classes_are_rejected() {
        let g = props(&[("media.class", "Audio/Source")]);
        assert!(audio_source_from_props(9, &g, None, None).is_none());
    }

    #[test]
    fn the_client_id_is_read_from_info_before_the_global() {
        let info = props(&[("client.id", "51")]);
        assert_eq!(node_client_id(&stream_global(), Some(&info)), Some(51));
        assert_eq!(node_client_id(&stream_global(), None), Some(50));
    }
}

#[cfg(test)]
mod pipewire_error_tests {
    use super::PipewireError;

    /// `Init` now carries the real `pipewire::Error` rather than its rendered message.
    #[test]
    fn init_failure_carries_the_pipewire_error_as_its_source() {
        let err = PipewireError::Init(pipewire::Error::CreationFailed);
        assert!(matches!(err, PipewireError::Init(_)));
        assert!(std::error::Error::source(&err).is_some());
    }

    /// `Connect` is a distinct call (`connect_rc`/`get_registry_rc`) from `Init`
    /// (`MainLoopRc::new`/`ContextRc::new`) and must stay distinguishable.
    #[test]
    fn connect_failure_carries_the_pipewire_error_as_its_source() {
        let err = PipewireError::Connect(pipewire::Error::NoMemory);
        assert!(matches!(err, PipewireError::Connect(_)));
        assert!(std::error::Error::source(&err).is_some());
    }

    /// A poisoned enumeration lock has no `Error` object to preserve as a source (the
    /// `PoisonError` borrows the guard and cannot outlive the function that produced it), so
    /// `kind` is the whole fact -- this pins that `Enumerate` still names which enumeration
    /// (video vs. audio) failed.
    #[test]
    fn enumerate_failure_names_which_enumeration_panicked() {
        let err = PipewireError::Enumerate { kind: "video" };
        assert!(matches!(err, PipewireError::Enumerate { kind: "video" }));
        assert!(std::error::Error::source(&err).is_none());
        assert!(err.to_string().contains("video"));
    }

    /// New variant: the OS refusing to spawn the stream-connect thread is not a `PipeWire`
    /// failure (nothing PipeWire-related has run yet) and must not be folded into `Init`.
    #[test]
    fn spawn_thread_failure_carries_the_io_error_as_its_source() {
        let err = PipewireError::SpawnThread(std::io::Error::other("no threads left"));
        assert!(matches!(err, PipewireError::SpawnThread(_)));
        assert!(std::error::Error::source(&err).is_some());
    }

    /// New variant: the stream-connect thread's report (or its timeout) crosses an `mpsc`
    /// channel that cannot carry a `pipewire::Error`, so only its rendered message survives --
    /// a genuine fact, not a cause being discarded for convenience (the real error is logged
    /// where it occurs, inside `run_stream`).
    #[test]
    fn stream_setup_failure_has_no_underlying_source() {
        let err = PipewireError::StreamSetup {
            reason: "stream setup timed out".to_owned(),
        };
        assert!(matches!(err, PipewireError::StreamSetup { .. }));
        assert!(std::error::Error::source(&err).is_none());
    }
}

/// M8: which video source is offered first decides which camera a default-configured page
/// opens, and it was offering a `v4l2loopback` with nothing feeding it. Element Call then
/// asked for that device by `deviceId: {exact: ...}` and every call paid the ten-second
/// first-frame timeout before falling through to the only real camera on the machine.
#[cfg(test)]
mod virtual_device_tests {
    use super::is_virtual_device;

    /// The two node names this machine actually produces, which is where the rule comes from.
    #[test]
    fn a_kernel_virtual_device_is_recognised_from_its_node_name() {
        assert!(is_virtual_device(
            "v4l2_input._sys_devices_virtual_video4linux_video11",
            None
        ));
        assert!(!is_virtual_device(
            "v4l2_input.pci-0000_15_00.0-usb-0_1.1_1.0",
            None
        ));
    }

    /// The device path says the same thing when it is present, and this camera reports none
    /// at all -- so neither signal may be required, and either is enough.
    #[test]
    fn the_device_path_is_believed_when_there_is_one() {
        assert!(is_virtual_device(
            "anything",
            Some("/sys/devices/virtual/video4linux/video11")
        ));
        assert!(!is_virtual_device("anything", Some("/dev/video6")));
        assert!(
            !is_virtual_device("anything", None),
            "no signal is not a virtual device"
        );
    }

    /// A name that merely contains the word must not be caught: this ranks real hardware
    /// below a loopback if it is wrong, and a camera called "Virtual Background Cam" is a
    /// real camera.
    #[test]
    fn the_word_alone_does_not_make_a_device_virtual() {
        assert!(!is_virtual_device("v4l2_input.usb-VirtualCam_Pro-01", None));
        assert!(!is_virtual_device("Virtual Background Camera", None));
    }
}
