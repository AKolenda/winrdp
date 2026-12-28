# iced_tiny_skia 0.14.1, patched

The software renderer the launcher draws with: `src/`, `Cargo.toml` and
`.cargo_vcs_info.json` from the crates.io archive `iced_tiny_skia-0.14.1.crate`
(SHA-256 `c267596d742714b1853cc10c3983a367762816fc4836bd3b79f76ce76787d6f8`), and
`LICENSE` (MIT) from [iced](https://github.com/iced-rs/iced) at the commit the archive
was published from. The root `Cargo.toml` puts it in place of the published crate
through `[patch.crates-io]`.

## Changes

iced repaints only the areas that changed, but 0.14.1 pays for the whole window in
each of them. Scrolling a long list in a maximized window has dozens.

- `engine.rs`, `draw_quad`: a flat, square-cornered background that reaches outside
  the repainted area is cut to that area. It used to be filled in full through the
  clip mask. Cut backgrounds get the same colors as in a full repaint. The
  mask rounded translucent ones, and edges that fall between two pixels, up to one
  level (of 255) differently.
- `engine.rs`, `adjust_clip_mask`: the new `ClipMask` remembers the rectangle it
  holds, so moving it clears and fills only the pixels of the old and new one.
  `lib.rs` and `window/compositor.rs` pass the new type along.
- `vector.rs`: SVGs use the fonts iced has already loaded, so starting does not scan
  the system's fonts a second time.

To see them, compare with the published crate:

```bash
curl -L https://static.crates.io/crates/iced_tiny_skia/iced_tiny_skia-0.14.1.crate | tar xz -C /tmp
diff -ru /tmp/iced_tiny_skia-0.14.1/src third_party/iced_tiny_skia/src
```

## When to remove it

iced replaced this renderer with `iced_vello_cpu` after 0.14, so moving to the next
iced release removes the need for it. If a later 0.14.x has equivalent changes, delete
this directory and the `[patch.crates-io]` entry and run `cargo xtask notices`.
