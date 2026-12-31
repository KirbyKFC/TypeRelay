//! Portable parts of TypeRelay. No input injection or GUI dependencies here.
pub mod pacing;
pub mod protocol;
pub mod settings;
pub mod text;

pub fn invalid(message: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, message)
}
