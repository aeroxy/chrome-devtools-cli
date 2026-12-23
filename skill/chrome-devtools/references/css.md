# CSS Debugging (`css-styles`)

`css-styles <selector>` answers "why does this element look like this?" for the
first element matching the selector, in one call. Prefer it to
`evaluate getComputedStyle(...)`: it shows which rule set each value and which
declarations lost.

```bash
chrome-devtools --target warm-squid css-styles '#go'
# (trimmed)
# Element: button#go.btn.primary
# Computed:
#   display: inline-block;
#   width: 38.5156px;
#   height: 51px;
#   background: rgb(10, 132, 255) none repeat scroll 0% 0% / auto padding-box border-box;
#   color: rgb(255, 255, 255);
#   padding: 16px 8px;
#   ...
# Rules (normal precedence order, highest first):
#   element.style {
#     [overridden] color: yellow;
#   }
#   .card .btn.primary (test.html:16) {
#     background: var(--brand, red); /* #0a84ff */
#     color: white !important;
#   }
#   .btn (test.html:15) {
#     [overridden] background: white;
#     padding: calc(var(--gap) * 2) var(--gap); /* calc(8px * 2) 8px */
#   }
# Inherited from body:
#   body (test.html:9) {
#     [overridden] color: var(--fg); /* #222 */
#   }
# (4 user-agent rule(s) hidden; --ua-rules shows them)

chrome-devtools --target warm-squid css-styles '.nav a' --computed z-index,position   # extra computed values
chrome-devtools --target warm-squid css-styles 'button' --ua-rules                    # include browser defaults
```

- **Computed** lists `display`, `width`, `height`, and what the shown rules set; a shorthand shows as one value when Chrome can write one.
- **Rules** are in normal precedence order, highest first. An `!important` declaration can beat one in a rule above it (`color: white !important` beats `element.style` here), so the tags, not the order, say what applies. Each has `file:line` (an inline `<style>` gives the document's line) and its enclosing `@media`/`@layer`/`@supports`/`@container`/nesting as wrapping blocks. `[overridden]` marks a declaration that applies nowhere; `[invalid]` and `[disabled]` mark ones that never could. `/* ... */` after a `var()` value is what it resolves to on that element (or, under "Inherited from", on that ancestor). An empty comment in it, written `/**\/` there, keeps apart tokens that would otherwise read as one, as Chrome does: `var(--size)px` with `--size: 20` resolves to `20/**\/px`, the number 20 and then `px`, which is no length.
- **Inherited from** lists properties that inherit, and any other property the element sets to `inherit` (`width: inherit` shows the parent's `width`). A user-agent rule on the element itself (common on `button`, `input`) can block inheritance even while hidden; the computed value is the final word.
- Not covered: pseudo-elements (`::before`), `@keyframes`, elements inside iframes or shadow roots. Use `--json`/`--toon` for structured output.
