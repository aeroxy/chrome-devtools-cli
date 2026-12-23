# Memory Leak Debugging (Heap Snapshots)

Find what an action leaves behind: snapshot the page at rest, after doing the
action N times, and after undoing it; compare per class; then ask one leaked
object what keeps it alive.

- **Never `cat`, `jq`, `grep` or read a `.heapsnapshot` file.** It is tens to
  hundreds of MB of flat number arrays. `compare-heapsnapshots` and
  `inspect-heapsnapshot-node` summarize it, offline (no Chrome connection), and
  page their output.
- **Take every snapshot of a series from one tab through one daemon, with no
  command for another tab in between.** The diff matches objects by V8 heap
  id, and V8 keeps the ids only while the daemon's session stays on the tab.
  A command for another tab moves that session, the daemon exits after 5 idle
  minutes (`caffeinate` in the background keeps it up), and another debugger
  leaving the tab, such as a closed DevTools window, resets the ids as well.
  The next snapshot then numbers every object afresh and the diff silently
  pairs unrelated objects: the CLI warns on stderr only when two snapshots
  share no ids at all.
- V8 collects garbage before it writes a snapshot, so whatever is in one is
  still reachable.

**1. Take three snapshots.** Repeat the action N times (10 here) so that a leak
grows by a recognizable multiple of N and stands out from background churn.

```bash
chrome-devtools --target warm-squid take-heapsnapshot --output /tmp/base.heapsnapshot
chrome-devtools --target warm-squid run-script /tmp/repeat.js -a n=10
chrome-devtools --target warm-squid take-heapsnapshot --output /tmp/target.heapsnapshot
# Undo what the action leaves in place (close a panel it opened, go back to the
# starting view). repeat.js below closes each dialog itself, so here there is
# nothing to undo and the third snapshot is simply a later one.
chrome-devtools --target warm-squid take-heapsnapshot --output /tmp/final.heapsnapshot
```

`/tmp/repeat.js` drives the action with the `ctx` helpers from
[CUSTOM_SCRIPTING.md](../CUSTOM_SCRIPTING.md); the selectors are the page's own:

```javascript
const n = ctx.args.n ?? 10;
for (let i = 0; i < n; i++) {
  await ctx.click('#open-dialog');
  await ctx.waitForSelector('.dialog', 5000);
  await ctx.click('.dialog .close');
  await ctx.wait(300);
}
return `repeated ${n} times`;
```

**2. Compare base → target, then base → final.**

```bash
chrome-devtools compare-heapsnapshots --base /tmp/base.heapsnapshot --current /tmp/target.heapsnapshot
# Classes with changes, largest sizeDelta first: showing 1-3 of 3
# idx,className,location,addedCount,removedCount,countDelta,addedSize,removedSize,sizeDelta
# 0,Detached <div>,,10,0,10,880,0,880
# 1,Detached <button>,,10,0,10,720,0,720
# 2,(compiled code),,3,0,3,360,0,360

chrome-devtools compare-heapsnapshots --base /tmp/base.heapsnapshot --current /tmp/final.heapsnapshot
# Classes with changes, largest sizeDelta first: showing 1-2 of 2
# idx,className,location,addedCount,removedCount,countDelta,addedSize,removedSize,sizeDelta
# 0,Detached <div>,,10,0,10,880,0,880
# 1,Detached <button>,,10,0,10,720,0,720
```

Treat a class whose `countDelta` is about a multiple of N in base → target and
does not drop in base → final as a leak candidate, not proof: a cache that fills
with ten views and then reuses them gives similar diffs. Here every open/close
left one dialog `<div>` and its `<button>` retained, while the `(compiled code)`
growth was gone by the final snapshot (a later one, since the script already
closed each dialog). Run another batch to see whether the counts keep growing,
then inspect the retaining path to decide whether the references are unintended.
Classes are grouped as in the DevTools
Memory panel: `Detached <div>` is DOM no longer in the document, `Function`
holds every closure and `system / Context` the variables they capture,
`{a, b, c}` groups plain objects by their properties, and `(string)`,
`(array)`, `(compiled code)`, `(object shape)` and `(system)` are by type.
As in DevTools, objects are also split by where their constructor is
defined, so two classes that share a name get separate rows: `location` gives
it as `scriptId:line:column`, line and column counted from 1 (V8 stores them
from 0), and is empty when the snapshot records none. Rows are paged: the
header gives the total and the `--offset` for the next page, `--limit` sets
the page size (default 50), and names longer than `--max-name-length`
characters (default 100) end in `…`.

**3. List the retained objects of a class** by its `idx`, largest change
first. `+` objects entered the class and are in the `--current` file; `-`
objects left it and are in `--base`. `alsoIn` names the other file when it
has the same id too: the object entered or left this class (a node that got
detached, say) rather than being allocated or freed. `~` objects
stayed in the class and changed size, from `previousSize` to `selfSize`: they
account for the part of `sizeDelta` that no `+` or `-` row explains. Inspect
each object in the file that has it under this class (`--current` for `~`).

```bash
chrome-devtools compare-heapsnapshots --base /tmp/base.heapsnapshot --current /tmp/final.heapsnapshot --class-index 0 --limit 3
# idx:0,className:Detached <div>,location:,addedCount:10,removedCount:0,countDelta:10,addedSize:880,removedSize:0,sizeDelta:880
#
# Objects, largest size change first: showing 1-3 of 10; next page: --offset 3
# + = entered this class, - = left it, ~ = stayed in it and changed size from previousSize; alsoIn = the other capture has this id too, so the object entered or left this class rather than being allocated or freed.
# op,nodeId,selfSize,previousSize,alsoIn
# +,101,88,,-
# +,103,88,,-
# +,105,88,,-
```

**4. Ask one of them what keeps it alive.** `inspect-heapsnapshot-node` prints
the node, its direct retainers (closest to the root first; weak edges excluded,
because they do not keep anything alive) and a retaining path from the root.
Distances and the path prefer the page's roots (`Window`, the DOM), as
DevTools measures distance: the path is the shortest from them, and from V8's
GC roots only when no page root reaches the node, so a shorter route through
V8 internals does not hide the one the page owns.

```bash
chrome-devtools inspect-heapsnapshot-node --file-path /tmp/final.heapsnapshot --node-id 105
# nodeId,nodeName,className,type,detachedness,selfSize,distance
# 105,"Detached <div class=""dialog"" role=""dialog"">",Detached <div>,native,detached,88,5
#
# Retainers, closest to the root first (weak edges excluded): showing 1-1 of 1
# edgeName,edgeType,nodeId,nodeName,type,selfSize,distance
# 2,element,11,(object elements),array,0,4
#
# Retaining path: shortest from the page's roots, else from the GC roots (5 edges, weak edges skipped):
# edgeName,edgeType,nodeId,nodeName,type,selfSize
# 4,shortcut,5,system / NativeContext / https://app.example,hidden,1240
# global_object,internal,7,Window (global*) / https://app.example,object,40544
# openDialogs,property,9,Array,object,32
# elements,internal,11,(object elements),array,0
# 2,element,105,"Detached <div class=""dialog"" role=""dialog"">",native,88
```

Read the path from the bottom up to the first edge the application owns: here
`window.openDialogs` keeps every closed dialog. That edge is where the fix
goes. `Retaining path: none found.` means the analysis found nothing holding
the node from the roots: usually it is garbage, but that is no guarantee, since
an incomplete snapshot or a link the analysis skips can hide a holder.
A step through a WeakMap entry holds its value only while both the key and the
WeakMap are alive, so the path goes through whichever is farther from the root
and is followed by a line naming the other (`Step 5 is conditional: …`); the
entry lets go of the value once either is gone. `--json` gives the same data
as objects (`retainers.items`, `retainingPath`, with `conditionalOn` on such a
step).

**Before changing code, tell the user what holds the objects and ask.** Common
causes are event listeners never removed, closures capturing large objects,
globals, and caches that only grow. Detached DOM in particular is sometimes an
intentional cache (for example of a navigation view), so ask before nulling a
reference to it.
