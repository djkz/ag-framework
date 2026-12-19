//! Optional editors for known calendar dates and nonnegative US dollar amounts.
//! Parse the draft again at the command boundary. Input restrictions only guide editing.
#[cfg(feature = "date")]
mod date;
#[cfg(feature = "date")]
pub use date::CalendarDay;
#[cfg(feature = "usd")]
mod usd;
#[cfg(feature = "usd")]
pub use usd::Usd;

#[cfg(all(target_arch = "wasm32", any(feature = "date", feature = "usd")))]
mod browser;
#[cfg(all(target_arch = "wasm32", feature = "date"))]
pub use browser::DateField;
#[cfg(all(target_arch = "wasm32", feature = "usd"))]
pub use browser::UsdField;
