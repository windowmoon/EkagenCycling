# assets

3D parts, textures and fonts bundled with the application.

- `parts/<set>/`: a part set (specification, section 4.4). `partset.ron`
  describes every part: its kind, its size in metres, which way it faces and
  where it came from. The models are in one folder per source, with that
  source's license text.

Before adding any third-party file, record its source and
license in `docs/CREDITS.md`. Only CC0 assets are used by default; see the
specification (`ekagencycling.md`, section 4.4) for the rules.
