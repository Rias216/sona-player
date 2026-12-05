pub(crate) mod app;
pub(crate) mod compatibility;
pub(crate) mod network;
#[cfg(feature = "profiling")]
pub(crate) mod profiling;
pub(crate) mod update;

pub(crate) use app::startup::launch;
