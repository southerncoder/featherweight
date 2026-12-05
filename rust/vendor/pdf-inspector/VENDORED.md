# Vendored pdf-inspector

Source: [pdf-inspector 1.27.2](https://crates.io/crates/pdf-inspector/1.27.2)
(firecrawl/pdf-inspector, MIT, see `LICENSE`), copied from the published crate.

## Change

One addition, in `src/extractor/mod.rs`:

- `PositionOptions::include_invisible` (field and builder). When set, the
  positioned-text readers also return invisible text (render mode 3). That is
  how OCR tools such as Acrobat Paper Capture store the words of a scanned page:
  as an invisible text layer behind the page image. The crate already extracts
  that layer for its markdown output; this only lets the positioned readers ask
  for it. Off by default, so every other caller is unchanged.

## Updating

Copy the new published crate over this folder (drop `.cargo-ok`,
`.cargo_vcs_info.json` and `Cargo.lock`), re-apply the change above, and bump
the version in `rust/Cargo.toml`. Drop the vendored copy once upstream exposes
the option.
