pub mod contract;
pub(crate) mod fallback;
mod host;
mod review;
pub mod service;
pub(crate) mod storage;
pub(crate) mod synthetic;
mod synthetic_data;
pub(crate) mod wasm;

#[cfg(test)]
mod tests;
