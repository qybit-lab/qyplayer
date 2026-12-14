#![deny(unsafe_code)]

#[cfg(any(test, feature = "ohos"))]
mod decoder;
#[cfg(any(test, feature = "ohos"))]
mod format;

#[cfg(feature = "ohos")]
#[allow(unsafe_code)]
mod ffi;
#[cfg(feature = "ohos")]
mod order;
#[cfg(feature = "ohos")]
#[allow(unsafe_code)]
mod output;
#[cfg(feature = "ohos")]
mod player;
#[cfg(any(test, feature = "ohos"))]
mod spectrum;
#[cfg(any(test, feature = "ohos"))]
mod visual;
