mod registry;
mod secure_fs;

#[cfg(test)]
pub(crate) use registry::MAX_ACCOUNT_SIZE;
pub(crate) use registry::{MAX_REGISTRATIONS, Registration, Store, random_hex};
#[cfg(test)]
pub(crate) use secure_fs::{acquire_lock, secure_open};
