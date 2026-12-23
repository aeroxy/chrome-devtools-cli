# Emulation

Overrides are per-tab: each page keeps its own viewport/geolocation/CSS media/URL-blocks (see [network.md](network.md) for blocking), persisting across navigation within that tab and isolated from other tabs (until cleared, the tab closes, or the daemon exits). `emulate` with no flags shows the active tab's state.

```bash
# Set viewport and geolocation
chrome-devtools --target warm-squid emulate --viewport 1920x1080 --geolocation 40.71,-74.00

# Emulate mobile device
chrome-devtools --target warm-squid emulate --viewport 375x812 --mobile --device-scale-factor 3

# Navigate with emulation (emulation applied before URL loads)
chrome-devtools --target warm-squid navigate https://example.com --viewport 375x812 --mobile

# Open new tab with emulation
chrome-devtools new-page https://example.com --viewport 375x812

# CSS media: dark mode, reduced motion, print styles, forced colors
chrome-devtools --target warm-squid emulate --media-feature prefers-color-scheme=dark
# Output: Media emulation set (prefers-color-scheme=dark)
chrome-devtools --target warm-squid emulate --media-feature prefers-reduced-motion=reduce --media print
# Output: Media emulation set (print; prefers-color-scheme=dark; prefers-reduced-motion=reduce)

# Show current overrides (the viewport, geolocation and media set above)
chrome-devtools --target warm-squid emulate
# Output: Viewport: 375x812 (scale: 1, mobile: true)
#         Geolocation: 40.71, -74 (acc: 100m)
#         Media: print; prefers-color-scheme=dark; prefers-reduced-motion=reduce
# After --clear-all, the same command prints: No emulation overrides active.

# Clear emulation overrides
chrome-devtools --target warm-squid emulate --clear-all        # clears everything
chrome-devtools --target warm-squid emulate --clear-viewport   # clears viewport only
chrome-devtools --target warm-squid emulate --clear-geolocation
chrome-devtools --target warm-squid emulate --clear-media      # media type and all features
```

`--media-feature name=value` adds to the features already set (setting one again replaces its value); clear them all with `--clear-media`. Supported: `prefers-color-scheme` (light, dark), `prefers-reduced-motion` and `prefers-reduced-transparency` (reduce, no-preference), `prefers-contrast` (more, less, custom, no-preference), `forced-colors` (active, none), `color-gamut` (srgb, p3, rec2020). Anything else is rejected before any override is applied, because Chrome would silently ignore it.

CSS media needs the daemon's session for the tab, as network mocks do: without the daemon, or when it could not attach to the tab, `--media` and `--media-feature` fail, because the override would end with the command. When it could not attach, the tab's media override isn't applied but the daemon still keeps it for the tab: `emulate` shows it as `saved for this tab, not applied`, and `--clear-media` clears it.

## Showing clicks on the page

For a person watching, a screen recording or a demo, Chrome can draw a ripple wherever the CLI clicks:

```bash
chrome-devtools --target warm-squid emulate --show-clicks
# Output: Clicks shown on the page
chrome-devtools --target warm-squid emulate --hide-clicks      # --clear-all turns it off too
```

It is off by default and set per tab. The ripple fades within half a second, but a screenshot taken right after a click can catch it. Like CSS media, it needs the daemon's session for the tab and fails without one.
