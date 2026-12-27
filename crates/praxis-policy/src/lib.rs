//! Identity, request permissions and project admission. The host supplies the
//! configured grants and resolves paths against its current trust snapshot.
pub mod identity;
pub mod owner;
pub mod permissions;
pub mod remote;
pub mod trust;
