pub mod audio_pipeline;
pub mod e2ee_io;
pub mod engine;
pub mod error;
pub mod livekit;
pub mod peer_connection;
pub mod stun;
pub mod video_pipeline;

pub use audio_pipeline::{
    start_playback as start_audio_playback,
    start_playback_with_diagnostics as start_audio_playback_with_diagnostics,
};
pub use e2ee_io::EncryptionPolicy;
pub use engine::{IoCommand, LiveKitCallMedia, LiveKitMediaSession, VideoFrameBuffer, WebRtcEngine};
pub use error::WebRtcError;
pub use livekit::{LiveKitRoom, RoomEvent};
pub use peer_connection::{PcEvent, PeerConnectionHandle};
pub use video_pipeline::VideoPipeline;

// Re-export E2EE types used by Tauri commands
pub use elementium_e2ee::{E2eeContext, E2eeOptions};
