//! Stand-in for Microsoft's `windows-link` 0.101.0 (MIT OR Apache-2.0).
//!
//! The original marks every import `kind = "raw-dylib"`. On the GNU toolchain
//! that makes rustc run `dlltool`, which needs an assembler (`as.exe`) that
//! rustup does not ship. This version only declares the functions; the DLLs
//! are passed to the linker by `build.rs` in the main crate.
//!
//! Limit: functions exported by ordinal only will not link.
//! Drop this folder and the `[patch]` entry when building with MSVC.
#![no_std]

#[macro_export]
macro_rules! link {
    ($library:literal $abi:literal ordinal($ordinal:literal) fn $name:ident($($params:tt)*) $(-> $ret:ty)?) => (
        unsafe extern $abi {
            pub fn $name($($params)*) $(-> $ret)?;
        }
        #[allow(non_camel_case_types)]
        pub type $name = unsafe extern $abi fn($($params)*) $(-> $ret)?;
    );
    ($library:literal $abi:literal $($link_name:literal)? fn $name:ident($($params:tt)*) $(-> $ret:ty)?) => (
        unsafe extern $abi {
            $(#[link_name = $link_name])?
            pub fn $name($($params)*) $(-> $ret)?;
        }
        #[allow(non_camel_case_types)]
        pub type $name = unsafe extern $abi fn($($params)*) $(-> $ret)?;
    )
}
