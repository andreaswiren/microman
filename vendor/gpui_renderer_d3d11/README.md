# gpui_renderer_d3d11, with shared pictures

This is `gpui_renderer_d3d11` 0.3.0 from crates.io (Apache-2.0, by Zed Industries), used by `app/Cargo.toml`
through `[patch.crates-io]`. Microman changed it so that the screen of a VM goes from texture to texture on
the graphics card. The original takes pictures only from memory, which is too slow for a large screen.

Changed: `src/shared.rs` is new. `src/directx_atlas.rs` fills an image from a shared texture when one was
offered, and uses the textures of such images again. `src/directx_devices.rs` tells which graphics card is
used. `src/gpui_renderer_d3d11.rs` makes `shared` public.

When GPUI is updated, take the new version of the crate and add these changes again, or drop the folder and
the patch if GPUI can do it by then.
