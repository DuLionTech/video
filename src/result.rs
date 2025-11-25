use std::string::FromUtf8Error;
use base64::DecodeError;
use thiserror::Error;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Error, Debug)]
pub enum Error {
    #[error(transparent)]
    WebRtc(#[from] webrtc::Error),
    #[error(transparent)]
    WebRtcMedia(#[from] webrtc_media::Error),
    #[error(transparent)]
    IOError(#[from] std::io::Error),
    #[error(transparent)]
    DecodeError(#[from] DecodeError),
    #[error(transparent)]
    FromUtf8Error(#[from] FromUtf8Error),
    #[error(transparent)]
    SerdeError(#[from] serde_json::Error),
}
