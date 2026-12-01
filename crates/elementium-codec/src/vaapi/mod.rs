//! Hardware video encoding through VAAPI.
//!
//! Split so each layer can be checked on its own: [`status`] turns return codes into
//! errors that cannot be ignored, [`display`] owns the connection to the driver,
//! [`resource`] gives every libva handle a distinct type with its own destructor,
//! [`image`] gets frames into surfaces, and the encoder above them is written against those
//! rather than against raw integers.
//!
//! That split is not decoration. libva's handles are all `u32`, its resources must be
//! destroyed in the reverse order of creation, and every call returns a status that is
//! silent when ignored. Each of those is a segfault waiting to happen, and each is
//! answered by a type here.

pub use crate::h264_bitstream as bitstream;
pub mod display;
pub mod h264;
pub mod h264_decode;
pub mod h264_params;
pub mod image;
pub mod jpeg;
pub mod jpeg_headers;
pub mod resource;
pub use crate::h264_slice_header as slice_header;
pub mod status;
pub mod vpp;

pub use display::Display;
pub use h264::H264Encoder;
pub use jpeg::JpegDecoder;
pub use status::Status;
