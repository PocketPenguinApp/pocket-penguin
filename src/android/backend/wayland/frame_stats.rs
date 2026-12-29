//! Frame-timing counters for performance work, enabled by creating `frame-stats` in the app's
//! files directory (`run-as <package> touch files/frame-stats`) before the app starts.
//! Every 2 s it logs how often the app redrew, how many new client buffers were committed (new
//! content, e.g. KWin frames), how fast those came while content was changing (`anim`: gaps
//! under 100 ms, i.e. during an animation, with a histogram of the gaps), and how long
//! rendering and the buffer swap took. Read with
//! `adb logcat | grep frame-stats`; SurfaceFlinger's `--latency` covers what reached the screen.
//!
//! It also counts `green` frames: KWin frames (dmabufs the app copies) in which at least a tenth
//! of a 32x18 sample grid has no red or blue but some green. That is what a YUV video frame turns
//! into when its chroma reads as zero instead of 128: red and blue clamp to 0 and green becomes
//! the luma plus ~135 (BT.601; ~77 in BT.709), so the picture shows in green only, from (0,135,0)
//! where it is black up to (0,255,0) where it is bright. Brave's green flashes are this (a
//! screen recording of the grayscale test video, 2026-10-27). A tenth, not more, because a video
//! that is not fullscreen covers only part of the screen. Each such frame is also logged on its
//! own.
//!
//! It also logs `BLACK` KWin frames (nearly every sample under 12 in red, green and blue), `EMPTY`
//! app frames (drawn with no client surface in them, so only the black clear colour shows) and
//! resizes of the phone's window that leave its size unchanged, to place a one-frame black flash.
//!
//! For the synctest client (/root/synctest: solid frames cycling red, green, blue, slow to draw)
//! it counts `mixed` frames (more than one of the three colours: partly drawn when read) and
//! `stale` ones (the same colour as the previous synctest frame: read before the new one landed).

use crate::android::utils::application_context::get_application_context;
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::gles::DMABUF_COPY_PROBE;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(2);

static ENABLED: OnceLock<bool> = OnceLock::new();
static COMMITS: AtomicU64 = AtomicU64::new(0);
static PROBED: AtomicU64 = AtomicU64::new(0);
/// Probed frames whose sampled rows disagreed, i.e. frames already torn when committed.
static TORN_AT_COMMIT: AtomicU64 = AtomicU64::new(0);
/// Probed frames that were a single flat colour, the denominator for `TORN_AT_COMMIT`.
static FLAT_FRAMES: AtomicU64 = AtomicU64::new(0);
/// Copied client frames still to log the levels of (set after a resize).
static LEVELS_LEFT: AtomicU64 = AtomicU64::new(0);
static GREEN: AtomicU64 = AtomicU64::new(0);
static GREEN_TOTAL: AtomicU64 = AtomicU64::new(0);
static SYNC_FRAMES: AtomicU64 = AtomicU64::new(0);
static SYNC_MIXED: AtomicU64 = AtomicU64::new(0);
static SYNC_STALE: AtomicU64 = AtomicU64::new(0);
/// The colour (0 red, 1 green, 2 blue) of the last solid synctest frame, 3 if none.
static SYNC_LAST: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(3);

const GRID: (usize, usize) = (32, 18);
/// A frame counts as green when this share of the grid is (in percent).
const GREEN_PERCENT: usize = 10;

/// Upper bounds (ms) of the buckets for gaps between new buffers during animations.
const GAP_BUCKETS: [u64; 7] = [9, 13, 18, 25, 34, 50, 100];

struct Gaps {
    last: Option<Instant>,
    count: u64,
    total: Duration,
    buckets: [u64; GAP_BUCKETS.len()],
}

static GAPS: Mutex<Gaps> = Mutex::new(Gaps {
    last: None,
    count: 0,
    total: Duration::ZERO,
    buckets: [0; GAP_BUCKETS.len()],
});

#[derive(Default)]
struct Window {
    start: Option<Instant>,
    redraws: u64,
    render: Duration,
    render_max: Duration,
    swap: Duration,
    swap_max: Duration,
}

static STATE: Mutex<Window> = Mutex::new(Window {
    start: None,
    redraws: 0,
    render: Duration::ZERO,
    render_max: Duration::ZERO,
    swap: Duration::ZERO,
    swap_max: Duration::ZERO,
});

pub fn enabled() -> bool {
    *ENABLED.get_or_init(|| {
        let enabled = get_application_context().data_dir.join("frame-stats").exists();
        if enabled {
            let _ = DMABUF_COPY_PROBE.set(probe_frame);
        }
        enabled
    })
}

/// Samples a committed dma-buf so the frame counters work on the zero-copy path.
///
/// [`probe_frame`] is normally reached through [`DMABUF_COPY_PROBE`], which only fires inside the
/// renderer's **copy** import — the path that already has the pixels mapped. Since the app began
/// allocating gralloc buffers and importing them through EGL, that path is never taken, so every
/// pixel-derived counter (`mixed`, `stale`, `green`, `BLACK`) silently read zero no matter what
/// reached the screen: a frame-stats run on 2026-12-29 reported `frames seen=0` while synctest was
/// demonstrably drawing 776 frames. Sampling here restores them, and the commit is the right place
/// because a texture is imported once per buffer but committed once per frame.
///
/// The mapping is only taken when frame-stats is on, and the buffers are allocated
/// `CPU_READ_OFTEN`, so reading them is what gralloc was told to expect. A failure to map is not
/// reported: there is nothing a user can do about it and it would log once a frame.
pub fn probe_committed_dmabuf(dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf) {
    use smithay::backend::allocator::Buffer;

    if !enabled() {
        return;
    }
    let (Some(fd), Some(stride), Some(offset)) = (
        dmabuf.handles().next(),
        dmabuf.strides().next(),
        dmabuf.offsets().next(),
    ) else {
        return;
    };
    let (width, height) = (dmabuf.width() as i32, dmabuf.height() as i32);
    // Every distinct buffer geometry, once each. `flat` counts that made no sense against what was
    // on screen until it turned out the probe never sees the full-screen surface at all, only the
    // cursor and small panels — so the sizes being sampled are themselves the diagnostic.
    {
        use std::sync::Mutex;
        static SEEN: Mutex<Vec<(i32, i32)>> = Mutex::new(Vec::new());
        let mut seen = SEEN.lock().unwrap();
        if !seen.contains(&(width, height)) && seen.len() < 12 {
            seen.push((width, height));
            log::info!(
                "frame-stats: now sampling {width}x{height} {:?} buffers",
                dmabuf.format().code
            );
        }
    }
    // One line, once: `probed=0` with frames plainly on screen meant the hook was never reached,
    // and there was no way to tell a buffer the probe skips from a hook in the wrong place.
    static NOTED: std::sync::Once = std::sync::Once::new();
    NOTED.call_once(|| {
        log::info!(
            "frame-stats: probing committed dmabufs, first was {width}x{height} {:?} stride {stride} offset {offset}",
            dmabuf.format().code
        );
    });
    let stride = stride as usize;
    let length = offset as usize + stride * height.max(0) as usize;
    if length == 0 {
        return;
    }

    // SAFETY: a read-only shared mapping of a dma-buf the guest exported; unmapped before return.
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            length,
            libc::PROT_READ,
            libc::MAP_SHARED,
            std::os::fd::AsRawFd::as_raw_fd(&fd),
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        // Once, with the reason: gralloc buffers do not always allow a direct CPU mapping (Android
        // expects AHardwareBuffer_lock), and a silent failure here is indistinguishable from a hook
        // that never runs — which cost a device session to tell apart.
        static FAILED: std::sync::Once = std::sync::Once::new();
        FAILED.call_once(|| {
            log::warn!(
                "frame-stats: cannot map committed dmabufs ({}), so the pixel counters stay at zero",
                std::io::Error::last_os_error()
            );
        });
        return;
    }
    // SAFETY: `length` bytes were just mapped at `ptr`, and the slice does not outlive the munmap.
    let pixels = unsafe { std::slice::from_raw_parts(ptr as *const u8, length) };
    probe_frame(&pixels[offset as usize..], stride, width, height, dmabuf.format().code);
    // SAFETY: unmapping exactly the mapping made above.
    unsafe {
        libc::munmap(ptr, length);
    }
}

/// Samples a copied dmabuf frame for unfinished-video green (see the module docs).
fn probe_frame(pixels: &[u8], stride: usize, width: i32, height: i32, format: Fourcc) {
    /// How to pull 8-bit red, green and blue out of one 32-bit little-endian pixel.
    enum Layout {
        /// Byte offsets of red and blue; green is byte 1 in both 8-bit orders.
        Bytes { red: usize, blue: usize },
        /// Ten bits each of blue, green and red from the low end up, two of alpha on top. KWin
        /// composites into these on this phone, so without them the probe only ever saw the
        /// cursor and every pixel counter read zero while frames were plainly on screen.
        Rgb30 { red_shift: u32, blue_shift: u32 },
    }
    let layout = match format {
        Fourcc::Argb8888 | Fourcc::Xrgb8888 => Layout::Bytes { red: 2, blue: 0 },
        Fourcc::Abgr8888 | Fourcc::Xbgr8888 => Layout::Bytes { red: 0, blue: 2 },
        Fourcc::Abgr2101010 | Fourcc::Xbgr2101010 => Layout::Rgb30 {
            red_shift: 0,
            blue_shift: 20,
        },
        Fourcc::Argb2101010 | Fourcc::Xrgb2101010 => Layout::Rgb30 {
            red_shift: 20,
            blue_shift: 0,
        },
        other => {
            // Once: a format nobody taught the probe about is the difference between "no tearing"
            // and "no measurement", and those must never look alike again.
            static UNKNOWN: std::sync::Once = std::sync::Once::new();
            UNKNOWN.call_once(|| {
                log::warn!("frame-stats: no pixel layout for {other:?}, so frames go uncounted");
            });
            return;
        }
    };
    let (width, height) = (width.max(0) as usize, height.max(0) as usize);
    if width == 0 || height == 0 {
        return;
    }
    let mut green = 0;
    let mut black = 0;
    // Green samples below saturation: a video's picture always has some, synctest's solid pure
    // green frames have none.
    let mut shaded_green = 0;
    // Samples that are synctest's pure red, green or blue.
    let mut primaries = [0usize; 3];
    let (mut level_sum, mut level_max) = (0u64, 0u8);
    // Mean colour of each sampled row, for the torn-at-commit test below.
    let mut row_colors: Vec<[u8; 3]> = Vec::with_capacity(GRID.1);
    // Whether each row was a single colour along its length, which is what makes a frame eligible
    // for the tear test at all.
    let mut row_flat: Vec<bool> = Vec::with_capacity(GRID.1);
    for row in 0..GRID.1 {
        let y = (2 * row + 1) * height / (2 * GRID.1);
        let mut row_sum = [0u64; 3];
        let mut row_low = [255u8; 3];
        let mut row_high = [0u8; 3];
        for column in 0..GRID.0 {
            let x = (2 * column + 1) * width / (2 * GRID.0);
            let Some(pixel) = pixels.get(y * stride + x * 4..y * stride + x * 4 + 4) else {
                return;
            };
            let (r, g, b) = match layout {
                Layout::Bytes { red, blue } => (pixel[red], pixel[1], pixel[blue]),
                Layout::Rgb30 {
                    red_shift,
                    blue_shift,
                } => {
                    let value = u32::from_le_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]);
                    // Ten bits down to eight, so every threshold below keeps its meaning.
                    let channel = |shift: u32| (((value >> shift) & 0x3ff) >> 2) as u8;
                    (channel(red_shift), channel(10), channel(blue_shift))
                }
            };
            let level = r.max(g).max(b);
            row_sum[0] += r as u64;
            row_sum[1] += g as u64;
            row_sum[2] += b as u64;
            for (channel, value) in [r, g, b].into_iter().enumerate() {
                row_low[channel] = row_low[channel].min(value);
                row_high[channel] = row_high[channel].max(value);
            }
            level_sum += level as u64;
            level_max = level_max.max(level);
            if r < 12 && g < 12 && b < 12 {
                black += 1;
            }
            if r < 16 && b < 16 && g >= 48 {
                green += 1;
                if g < 240 {
                    shaded_green += 1;
                }
            }
            match (r > 230, g > 230, b > 230, r < 25, g < 25, b < 25) {
                (true, _, _, _, true, true) => primaries[0] += 1,
                (_, true, _, true, _, true) => primaries[1] += 1,
                (_, _, true, true, true, _) => primaries[2] += 1,
                _ => {}
            }
        }
        let samples_in_row = GRID.0 as u64;
        row_colors.push([
            (row_sum[0] / samples_in_row) as u8,
            (row_sum[1] / samples_in_row) as u8,
            (row_sum[2] / samples_in_row) as u8,
        ]);
        row_flat.push(
            (0..3).all(|channel| row_high[channel].saturating_sub(row_low[channel]) <= 16),
        );
    }
    PROBED.fetch_add(1, Ordering::Relaxed);
    // Was this frame already torn when the client handed it over?
    //
    // Restricted to frames that should be a single flat colour, because that is the only content
    // where a tear is distinguishable from the picture: a row is "flat" when every sample along it
    // agrees, and a frame counts only when all of its rows are flat. Wallpaper and panels vary
    // along each row, so they are excluded rather than reported as torn — an earlier version of
    // this test skipped that filter and an idle desktop scored 28 "torn" frames out of 102, which
    // is the number it would report whether or not anything was wrong.
    //
    // Compared per channel, because pure red and pure green share a brightness and a single level
    // cannot tell them apart.
    let flat = |color: &[u8; 3], other: &[u8; 3]| {
        (0..3).all(|channel| color[channel].abs_diff(other[channel]) <= 16)
    };
    let all_rows_flat = row_flat.iter().all(|flat| *flat);
    // Full-screen buffers only. The cursor is 79x79 and trivially uniform, and at idle it is most
    // of what gets committed — it made `flat` read 26 of 34 on a desktop showing a photographic
    // wallpaper, and its arrow shape then counted as "torn". A tear test whose denominator is the
    // mouse pointer measures nothing.
    let full_screen = (width as i64 * height as i64) > 1_000_000;
    if full_screen && all_rows_flat && !row_colors.is_empty() {
        FLAT_FRAMES.fetch_add(1, Ordering::Relaxed);
        let first = row_colors[0];
        if !row_colors.iter().all(|color| flat(color, &first)) {
            TORN_AT_COMMIT.fetch_add(1, Ordering::Relaxed);
        }
    }
    let samples = GRID.0 * GRID.1;
    if LEVELS_LEFT.load(Ordering::Relaxed) > 0 {
        LEVELS_LEFT.fetch_sub(1, Ordering::Relaxed);
        log::info!(
            "frame-stats: client frame {format:?} {width}x{height} levels (0-255): max {level_max}, mean {}",
            level_sum / samples as u64
        );
    }
    probe_synctest(primaries, samples);
    if black * 100 >= samples * 95 {
        log::warn!(
            "frame-stats: BLACK client frame: {}% of samples ({width}x{height})",
            black * 100 / samples
        );
    }
    if green * 100 >= samples * GREEN_PERCENT && shaded_green > 0 {
        GREEN.fetch_add(1, Ordering::Relaxed);
        let total = GREEN_TOTAL.fetch_add(1, Ordering::Relaxed) + 1;
        log::warn!(
            "frame-stats: GREEN frame #{total}: {}% of samples ({width}x{height})",
            green * 100 / samples
        );
    }
}

/// A client committed a new buffer.
/// Why frame callbacks went out: with a redraw (the app's own loop), on a display refresh, or as
/// soon as a commit was taken.
#[derive(Clone, Copy)]
pub enum Release {
    Redraw,
    Vsync,
    Commit,
}

/// Frame-callback timing: how long a client's new frame waited for its callbacks (commit to
/// release), and how long the client took to produce the next frame (release to commit).
#[derive(Default)]
struct Callbacks {
    last_release: Option<Instant>,
    /// The first commit since the last release, which the next release answers.
    pending_commit: Option<Instant>,
    released: [u64; 3],
    wait: Duration,
    wait_max: Duration,
    waits: u64,
    produce: Duration,
    produces: u64,
}

static CALLBACKS: Mutex<Callbacks> = Mutex::new(Callbacks {
    last_release: None,
    pending_commit: None,
    released: [0; 3],
    wait: Duration::ZERO,
    wait_max: Duration::ZERO,
    waits: 0,
    produce: Duration::ZERO,
    produces: 0,
});

/// Frame callbacks went out to the clients' surfaces.
pub fn callbacks_released(why: Release) {
    if !enabled() {
        return;
    }
    let now = Instant::now();
    let mut cb = CALLBACKS.lock().unwrap();
    cb.released[why as usize] += 1;
    if let Some(commit) = cb.pending_commit.take() {
        let wait = now - commit;
        cb.wait += wait;
        cb.wait_max = cb.wait_max.max(wait);
        cb.waits += 1;
    }
    cb.last_release = Some(now);
}

fn callback_commit(now: Instant) {
    let mut cb = CALLBACKS.lock().unwrap();
    if cb.pending_commit.is_none() {
        cb.pending_commit = Some(now);
        if let Some(release) = cb.last_release {
            cb.produce += now - release;
            cb.produces += 1;
        }
    }
}

fn take_callbacks() -> String {
    let mut cb = CALLBACKS.lock().unwrap();
    let ms = |d: Duration, n: u64| d.as_secs_f64() * 1000.0 / n.max(1) as f64;
    let text = format!(
        "cb[redraw={} vsync={} commit={} wait avg={:.2}ms max={:.2}ms produce avg={:.2}ms]",
        cb.released[Release::Redraw as usize],
        cb.released[Release::Vsync as usize],
        cb.released[Release::Commit as usize],
        ms(cb.wait, cb.waits),
        ms(cb.wait_max, 1),
        ms(cb.produce, cb.produces),
    );
    cb.released = [0; 3];
    cb.wait = Duration::ZERO;
    cb.wait_max = Duration::ZERO;
    cb.waits = 0;
    cb.produce = Duration::ZERO;
    cb.produces = 0;
    text
}

pub fn buffer_committed() {
    if !enabled() {
        return;
    }
    COMMITS.fetch_add(1, Ordering::Relaxed);
    let now = Instant::now();
    callback_commit(now);
    let mut gaps = GAPS.lock().unwrap();
    if let Some(gap) = gaps.last.map(|last| now - last) {
        let ms = gap.as_millis() as u64;
        if let Some(bucket) = GAP_BUCKETS.iter().position(|&bound| ms < bound) {
            gaps.count += 1;
            gaps.total += gap;
            gaps.buckets[bucket] += 1;
        }
    }
    gaps.last = Some(now);
}

/// Classifies a frame that is (mostly) synctest output; see the module docs.
fn probe_synctest(primaries: [usize; 3], samples: usize) {
    let total: usize = primaries.iter().sum();
    if total * 10 < samples * 6 {
        return;
    }
    SYNC_FRAMES.fetch_add(1, Ordering::Relaxed);
    let present = primaries.iter().filter(|&&n| n * 50 >= samples).count();
    if present > 1 {
        SYNC_MIXED.fetch_add(1, Ordering::Relaxed);
        log::warn!("frame-stats: synctest MIXED frame r/g/b samples {primaries:?}");
        SYNC_LAST.store(3, Ordering::Relaxed);
        return;
    }
    let colour = (0..3).max_by_key(|&i| primaries[i]).unwrap_or(0) as u8;
    if SYNC_LAST.swap(colour, Ordering::Relaxed) == colour {
        SYNC_STALE.fetch_add(1, Ordering::Relaxed);
    }
}

/// "anim=<fps> gaps[<9ms:n <13:n ...]" for the window, and resets it.
fn take_gaps() -> String {
    let mut gaps = GAPS.lock().unwrap();
    let fps = if gaps.count > 0 {
        gaps.count as f64 / gaps.total.as_secs_f64()
    } else {
        0.0
    };
    let buckets = GAP_BUCKETS
        .iter()
        .zip(gaps.buckets)
        .map(|(bound, n)| format!("<{bound}:{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    gaps.count = 0;
    gaps.total = Duration::ZERO;
    gaps.buckets = [0; GAP_BUCKETS.len()];
    format!("anim={fps:.1}fps gaps-ms[{buckets}]")
}

/// One redraw: `render` is building and drawing the frame, `swap` is submitting it.
pub fn redrawn(render: Duration, swap: Duration) {
    if !enabled() {
        return;
    }
    let mut window = STATE.lock().unwrap();
    let now = Instant::now();
    let start = *window.start.get_or_insert(now);
    window.redraws += 1;
    window.render += render;
    window.render_max = window.render_max.max(render);
    window.swap += swap;
    window.swap_max = window.swap_max.max(swap);
    let elapsed = now - start;
    if elapsed < WINDOW {
        return;
    }
    let secs = elapsed.as_secs_f64();
    let n = window.redraws.max(1) as f64;
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    log::info!(
        "frame-stats: redraws={:.1}/s new-buffers={:.1}/s {} {} probed={} flat={} torn-at-commit={} green={} (total {}) sync[frames={} mixed={} stale={}] render avg={:.2}ms max={:.2}ms swap avg={:.2}ms max={:.2}ms",
        window.redraws as f64 / secs,
        COMMITS.swap(0, Ordering::Relaxed) as f64 / secs,
        take_gaps(),
        take_callbacks(),
        PROBED.swap(0, Ordering::Relaxed),
        FLAT_FRAMES.swap(0, Ordering::Relaxed),
        TORN_AT_COMMIT.swap(0, Ordering::Relaxed),
        GREEN.swap(0, Ordering::Relaxed),
        GREEN_TOTAL.load(Ordering::Relaxed),
        SYNC_FRAMES.swap(0, Ordering::Relaxed),
        SYNC_MIXED.swap(0, Ordering::Relaxed),
        SYNC_STALE.swap(0, Ordering::Relaxed),
        ms(window.render) / n,
        ms(window.render_max),
        ms(window.swap) / n,
        ms(window.swap_max),
    );
    *window = Window {
        start: Some(now),
        ..Window::default()
    };
}

/// The app drew a frame with no client surface in it although toplevels exist.
pub fn empty_frame(toplevels: usize) {
    if enabled() {
        log::warn!("frame-stats: EMPTY app frame ({toplevels} toplevels, none drawn)");
    }
}

/// The phone's window was resized; `same` when the size didn't change.
pub fn window_resized(width: i32, height: i32, same: bool) {
    if enabled() {
        if !same {
            LEVELS_LEFT.store(40, Ordering::Relaxed);
        }
        log::warn!(
            "frame-stats: window resize to {width}x{height}{}",
            if same { " (same size)" } else { "" }
        );
    }
}
