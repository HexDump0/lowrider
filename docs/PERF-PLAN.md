# Performance plan

Step-by-step work plan for making VIctory-xmem faster on a PC with separate system RAM and VRAM. The reasoning behind each step is in `reports/PERF-FINAL-VERDICT.md` (the verdict and its order) and `reports/PERF-SPLIT-MEMORY.md` (code references and estimates). Item numbers such as P1 and E2 refer to those reports.

Each step lists what you do (play, rebuild, run root commands) and what I do (code, builds, reading logs). Tick the boxes as we go. A step ends with a check, and the result of that check decides whether the next step is worth doing or what it should change.

Work happens on a branch `perf`, cut from `fsr-output`, one commit per step. Every code change ships behind an environment switch that is off by default until its check passes, so `main` and `fsr-output` stay playable.

## How every test run works

These conditions apply to every run in steps 1 to 9, so that two runs can be compared.

- Settings: FSR quality at 2560x1440, ray tracing off (`VICTORY_BVH_BUILDER=0`).
- No frame cap while measuring. The 30 fps cap in `run.conf` hides any gain above 30, so test runs use `VICTORY_FRAME_INTERVAL_MS=10` (the default) and you can put 33 back for normal play.
- One fixed spot. You pick a save and a place where the frame rate dropped before, and write it below. Each run is: load the save, stand still at the spot for 60 seconds, walk the same short route for 60 seconds, then drive the same route through a busy street for 60 seconds. Standing scenes overstate playable fps: fps falls as draws per frame rise (see `docs/RESEARCH-VICTORY-ISSUE-3703.md` §3.4), so I also report fps per band of draws per frame.
- A sampler (`local/perf/sample.sh`) records GPU load, VRAM controller load, power and clocks twice a second for as long as the game runs. Tell me roughly when you started standing, walking and driving, so I can line the samples up with the game log.

Test spot (you fill this in):

```
Save: any; return to the main character's house after loading
Place: in front of the main character's house (signal = start of standing)
Walking route: about 5 s after the signal, walk a short way around the house
Driving route: from the house to the main road and back to the house, then quit
```

## Step 0: merge main (done)

- [x] Me: merged main `baf0468` into `fsr-output` (commit `6feb2c5`), resolved the README conflict as agreed, built it and ran the FSR and resolution tests.

## Step 1: rebuild the patched drivers (done)

The new main can move title memory between RAM and VRAM while the game runs, and can test ray-tracing nodes on the card's hardware. Both need the new Mesa and vkd3d patches built.

- [x] You: rebuilt Mesa and vkd3d with `./setup.sh mesa vkd3d prefix`.
- [x] You: started the game and let it prepare pipelines.
- [x] Me: checked the log. Page moves are on (`page residency:` shows 13,717 pages moved up in one run), and the hardware node test passes its self-test. It broke world textures on this card until upstream PR #41 (`a185b1e`) moved its startup probe into its own process; with that merged it runs fine.

Check: passed.

## Step 2: baseline, with and without page moves (P0)

This is the measurement the later steps compare against. It also shows whether main's page moves already help.

- [x] Me: set the test settings in `run.conf` (no frame cap, FSR quality, `VICTORY_PAGES=1`) and started the sampler.
- [x] You: do one test run at the spot (2026-11-30, about 2 min 20 s of play after the signal).
- [x] Me: switch to `VICTORY_PAGES=0`.
- [x] You: do a second test run.
- [x] Me: compare fps, time waiting on the GPU, GPU load, VRAM controller load and power, and read how much of each memory pool the `page residency:` line puts on the card, including how much of the 185 MB descriptor pool is struck (kept in RAM because the CPU keeps touching it).
- [ ] Optional, if you care about ray tracing: one run each with `VICTORY_BVH_BUILDER=1` and `VICTORY_BVH_HARDWARE=1`, then `=0`.

Check: if page moves raise fps and VRAM controller load, memory placement is the right lever and step 6 gets priority. If most of the descriptor pool is struck, step 6 is required.

Result: page moves help a little where it is busy (fps by draws per frame, page moves on against off: 27.8 against 26.8 at 6 to 8k draws, 27.2 against 25.3 at 8 to 10k), about 4 to 7 %, close to the noise of a 2-minute run. GPU load, VRAM controller load (7 %) and power (180 W) do not move at all. So moving title pages as main does is not the big lever. The card reports itself busy 93 to 97 % of the time at full clock but draws only about half its 355 W board power and barely uses its VRAM bandwidth: it is mostly waiting, not computing. Most of the descriptor pool stays in RAM (52 of 185 MB on the card, 80 MB touched by the CPU), so step 6 is still required, and steps 3 to 5 should show where the waiting comes from.

## Step 3: count the GPU drains from page-table edits (E2)

The kernel makes a submission wait for the whole GPU to finish whenever the page tables changed just before it. This step counts how often that happens. `trace-cmd` is not installed, so the command uses the kernel's trace files directly and needs root.

- [x] You: during gameplay at the spot, run (the script holds the trace commands; a pasted one-liner breaks across lines):
  ```sh
  sudo sh ~/Git/VIctory-xmem/local/perf/trace-vmflush.sh
  ```
- [x] Me: count VM flushes per GPU job on the graphics ring and jobs per frame from `local/perf/amdgpu-trace.txt`.

Check: if close to every job carries a VM flush, step 7 is worth a lot. If few do, step 7 drops down the list.

Result (5 s at the house, about 26 fps and 10,500 draws a frame):

| Ring | Jobs | Per frame | VM flushes |
|---|---|---|---|
| graphics (`gfx_0.0.0`) | 7,131 | about 54 | 1,892 (27 % of its jobs, about 14 a frame) |
| `sdma1` | 13,827 | about 105 | none |
| `sdma0` | 422 | about 3 | 101 |
| compute (4 queues) | 674 | about 5 | 338 (half of their jobs) |

About one graphics job in four waits for a VM flush, so about 14 times a frame the card drains before going on. That is not "close to every job", but it is not few either. The bigger surprise is `sdma1`: about 105 jobs a frame on a copy engine. They are most likely the kernel's page-table updates for the patched Mesa's map and unmap calls (the game log counts over half a million maps and 150,000 unmaps in a few minutes); the kernel runs page-table updates on the SDMA rings, but which ring these are is not confirmed. Graphics jobs that need those updates wait for them. Step 7 batches exactly these edits, so it stays in the plan at its place; it is worth more than the flush count alone suggests.

## Step 4: diagnostics build for the counts the normal build hides (E5)

- [x] Me: build the diagnostics version (`PROFILE=diag ./build.sh` in the distrobox) and point `run.conf` at it with `EXE=`, plus `VICTORY_PORT_TIMES=1`.
- [x] You: do one test run.
- [x] Me: read the number of indirect-argument clamp passes per frame, the barrier counts, what the GPU spends on uploads and copies, and which texture causes waits. Then switch `run.conf` back to the release build.

Check: the clamp pass count decides whether step 5 is a small or a large win.

Result (medians over the 2 min 20 s run; the diagnostics build ran at 25 fps and 10,300 draws a frame):

- Indirect-argument clamp passes: about 172 a frame, covering about 9,500 indirect executions, every one of them clamped. 5,650 of those are mesh draws.
- The title's barrier calls: about 920 a frame, 710 of them making draws wait.
- The card's time on all compute dispatches, clamp passes included: only 2.4 ms a frame in 177 dispatches (by their own timestamps), plus 1.3 ms for FSR. So the clamp work itself is cheap. What most likely costs is the drain around each of the 172 passes, where the card finishes all earlier drawing before the clamp runs and the next draws wait for it; step 5's clamp-off run measures that.
- Uploads and copies: nothing moves over the bus during play (0 MB of host copies a frame, 40 KB of title buffer copies in place).
- The CPU side waits about 8.5 ms a frame for the card (the cap of 256 lists in flight), and the thread that lands finished work sits idle 33 to 40 ms a frame waiting for the card. The game is GPU-bound, as in step 2.
- Texture waits: late textures arrive in about 0.2 s at the median, but the slowest take seconds. That is pop-in, not frame time.

So step 5 should be a large win: 172 drains a frame is the biggest stall count found so far.

## Step 5: indirect-draw clamp (P3)

About 9,000 indirect draws per frame have their arguments checked by a compute pass, and each batch of checks ends with a barrier that stalls the GPU's command processor.

The current code already batches the way VKtory does (`crates/victory-gpu/src/indirect/batch.rs`): one pass clamps every single-record execution between two points where their arguments may change, and the step 4 run shows every clamp going through such batches (0 clamped alone, about 172 passes a frame). A batch ends whenever a title barrier waits for a draw or dispatch whose shaders can store to buffers, whether or not they could have touched the arguments. So what is left to try is fewer batch ends, and the first question is how much the clamp costs at all.

- [x] Me: fix the counter that always reported every in-place execution as clamped alone (`draw.rs:294`; it now counts only those clamped alone), and add `VICTORY_INDIRECT_CLAMP=0`, which skips the clamp and reads the title's arguments as they are. Branch `perf`.
- [x] You: one test run with `VICTORY_INDIRECT_CLAMP=0`.
- [x] Me: compare.

Check: clamp-off shows whether the 172 passes a frame are worth working on.

Result: clamp-off cannot be measured. Two seconds into the first world draws (about 530 a frame, still in the loading screen) the graphics ring timed out, its reset failed, and the kernel reset the whole GPU (VRAM lost), which took the GNOME session down with it. The title's arguments do need the clamp, even at load. I removed the switch again; the counter fix stays.

Step 5 is parked. The cost of the 172 passes a frame can still be measured without running unclamped, from a GPU capture (step 10, RGP): the gaps around the clamp passes show what the drains cost. If that shows a large share, the next change is to end batches only where the written buffers can hold arguments.

## Step 6: keep a VRAM copy of the descriptor records (P1)

Every translated shader reads the title's descriptor records before touching a texture or buffer, and those records live in system RAM. VKtory measured a dependent read from system RAM at about 45 times slower than from VRAM.

- [x] Me: keep a copy of the records in VRAM, update only the slots that changed before each submission, and point the shaders at it. Behind a switch, off by default: `VICTORY_RECORDS_COPY=1` (branch `perf`).
  - The copy is ours, on the card, in the title's address space low enough that the shaders reach it the way they reach the records today. It covers the view heap whose slots the title's stores mark (`port_descriptors`), copied whole once, then by the marked runs and the audit runs in every round of the heaps' records, which a submission waits for.
  - Shaders read the copy's place from one more row of the records' table; a record outside the copied heap is read in title memory as before. With the switch off the shaders and their cache key are as they were.
  - Checked: all 26,084 programs in `shaders.rpf` translated with the copy on validate exactly as with it off (14,247 vertex and pixel, 2,682 compute, 8,694 of 8,765 mesh; the 71 mesh programs that fail, fail the same way without it), and about 1.3 million record reads went through the copy path.
  - Risk: a slot the title changes without its stores marking it is read stale from the copy until the audit sweep reaches it (the whole heap about every 150 rounds, a few tenths of a second). Today such a slot would also miss its place in the slot table, so the marks are expected to be complete.
- [ ] You: a test run with the switch on (the first start translates every shader again). Step 2's pages-on run is the comparison. Also play a few minutes in a busy area and look for wrong, missing or flickering textures.
- [ ] Me: compare and check that the submit thread did not become the new limit.

Check: fps and VRAM controller load go up with no visual errors. This is the step expected to win the most, 10 to 30 % of GPU frame time by the estimate in the report.

## Step 7: batch the page-table edits (P2)

Today the patched Mesa applies pending page-table edits before every GPU submission. It should apply them only before a submission that needs them, and skip edits that change nothing.

- [ ] Me: change the Mesa patch and rebuild Mesa (`./setup.sh mesa` in the distrobox; I run it).
- [ ] You: one test run, plus the step 3 trace command again during it.
- [ ] Me: compare VM flushes per job and fps against step 3.

Check: far fewer VM flushes per job, no missing or corrupt geometry or textures.

## Step 8: fewer full barriers and fewer GPU jobs (P4)

- [ ] Me: replace the 2 to 3 full barriers around each placed buffer copy with one narrow pair per run of copies, and send one submission per batch of lists instead of one per cut part (55 to 70 a frame today). Each behind its own switch.
- [ ] You: test runs with each switch on, then both.
- [ ] Me: compare and keep what helps.

## Step 9: let the large GPU heaps move too, and tune the move rate (P5)

Main's page moves skip the committed GPU heaps (at least 2.3 GB) and move at most 8 MiB per second.

- [ ] Me: make those heaps movable behind `VICTORY_PAGES`, and raise the move rate if step 2 showed promotion lagging.
- [ ] You: two test runs, and a few minutes of normal play to watch for stutters. A page the CPU still touches while it sits in VRAM shows up as CPU-side hitches.
- [ ] Me: compare and check the residency log.

## Step 10: see what is left (E4)

- [ ] Me: add these two lines to `run.conf`:
  ```sh
  MESA_VK_TRACE=rgp
  MESA_VK_TRACE_TRIGGER=/tmp/trigger
  ```
- [ ] You: install Radeon GPU Profiler from AMD's site. Start the game, stand at the spot, run `touch /tmp/trigger` to capture one frame, then open the capture in RGP.
- [ ] You and me: go through the capture together (you share screenshots or the views I ask for: barriers, gaps between submissions, wave occupancy, slowest passes).
- [ ] Me: pick the next items from the rest of the report (texture upload waits, barrier translation, early depth, readbacks, the VRAM sweep) by what the capture shows, and add them here as new steps.

## Later

- Async compute: run the title's compute work on its own GPU queue. Large and risky, so only once the steps above have shown how much GPU time is still idle.
- Look at VKtory again if it gets its renderer thread under its GPU time, supports RDNA3 cards and gains an FSR path on Vulkan.

## Results

| Step | Run | fps (mean / worst 10 %) | GPU wait ms | GPU busy | VRAM controller | Power | Notes |
|---|---|---|---|---|---|---|---|
| 2 | pages on | 27.0 / 23.3 | 8.6 | 93 % (log: 97 %) | 7 % | 182 W | 7,660 draws a frame; sclk 2,720 MHz median. Descriptor pool (7): 52 of 185 MB on the card, 80 MB touched by the CPU |
| 2 | pages off | 28.8 / 23.9 (median 27.2) | 8.7 | 93 % (log: 97 %) | 7 % | 180 W | 7,070 draws a frame; the mean is lifted by two low-draw windows (63 and 45 fps) at the start and end |
