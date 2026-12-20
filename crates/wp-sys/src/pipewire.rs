// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The PipeWire and SPA structures WirePlumber's API mentions, as opaque types (the GIR file names them only by
//! their C type). Written by hand; `lib.rs` gets `mod pipewire; pub use pipewire::*;` after each generation.

macro_rules! opaque {
    ($($name:ident),* $(,)?) => {
        $(
            #[repr(C)]
            #[allow(non_camel_case_types)]
            pub struct $name {
                _data: [u8; 0],
                _marker: core::marker::PhantomData<(*mut u8, core::marker::PhantomPinned)>,
            }
        )*
    };
}

opaque!(
    pw_context,
    pw_core,
    pw_impl_node,
    pw_permission,
    pw_properties,
    pw_proxy,
    spa_dict,
    spa_json,
    spa_log,
    spa_pod,
    spa_type_info,
);
