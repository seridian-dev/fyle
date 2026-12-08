# Changelog

## 0.10.1

- Fix: the GUI builds again on current stable Rust (1.100). The old `objc2` crates pulled in by winit/glutin are vendored with two optional iterator overrides removed.
- Fix: `fyle-cli logs --tail` explains that it needs a whole number from 1 to 1000.
- `fyle --help` and `fyle-cli --help` credit Seridian.
- README refresh, screenshot, link preview image, and issue/PR templates.
