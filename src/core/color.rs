//! Color descriptions for wp_color_management_v1, kept free of Wayland types so they can be
//! unit-tested on any machine (`rustc --test src/core/color.rs`).
//!
//! The compositor tells clients (nested KWin, gamescope) which color space it would like them
//! to render in, records the description each client tags its surface with, and turns that
//! description into the Android dataspace of the window's buffers, so SurfaceFlinger shows
//! the pixels as what they are. Numbers follow the protocol: primaries in millionths, the
//! minimum luminance in 1/10000 cd/m², other luminances in cd/m².

/// Named primaries, numbered as in `wp_color_manager_v1.primaries`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamedPrimaries {
    Srgb = 1,
    PalM = 2,
    Pal = 3,
    Ntsc = 4,
    GenericFilm = 5,
    Bt2020 = 6,
    Cie1931Xyz = 7,
    DciP3 = 8,
    DisplayP3 = 9,
    AdobeRgb = 10,
}

impl NamedPrimaries {
    /// The ones this compositor advertises: what Android can show and KWin uses.
    pub const SUPPORTED: [NamedPrimaries; 4] = [
        NamedPrimaries::Srgb,
        NamedPrimaries::DisplayP3,
        NamedPrimaries::DciP3,
        NamedPrimaries::Bt2020,
    ];

    pub fn from_u32(value: u32) -> Option<Self> {
        Self::SUPPORTED.into_iter().find(|p| *p as u32 == value)
    }

    pub fn chromaticities(self) -> Chromaticities {
        const D65: (f64, f64) = (0.3127, 0.3290);
        let (r, g, b, w) = match self {
            NamedPrimaries::Srgb => ((0.64, 0.33), (0.30, 0.60), (0.15, 0.06), D65),
            NamedPrimaries::DisplayP3 => ((0.680, 0.320), (0.265, 0.690), (0.150, 0.060), D65),
            NamedPrimaries::DciP3 => ((0.680, 0.320), (0.265, 0.690), (0.150, 0.060), (0.314, 0.351)),
            NamedPrimaries::Bt2020 => ((0.708, 0.292), (0.170, 0.797), (0.131, 0.046), D65),
            // Not advertised; never constructed from client input.
            _ => ((0.64, 0.33), (0.30, 0.60), (0.15, 0.06), D65),
        };
        Chromaticities { r, g, b, w }
    }
}

/// CIE 1931 xy chromaticities of the red, green and blue primaries and the white point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Chromaticities {
    pub r: (f64, f64),
    pub g: (f64, f64),
    pub b: (f64, f64),
    pub w: (f64, f64),
}

impl Chromaticities {
    /// From the protocol's eight integers (millionths), in r, g, b, w order.
    pub fn from_protocol(v: [i32; 8]) -> Self {
        let f = |i: usize| (v[i] as f64 / 1e6, v[i + 1] as f64 / 1e6);
        Chromaticities { r: f(0), g: f(2), b: f(4), w: f(6) }
    }

    pub fn to_protocol(self) -> [i32; 8] {
        let e = |x: f64| (x * 1e6).round() as i32;
        [
            e(self.r.0), e(self.r.1), e(self.g.0), e(self.g.1),
            e(self.b.0), e(self.b.1), e(self.w.0), e(self.w.1),
        ]
    }

    /// Which advertised named set these are, within rounding (clients that send coordinates
    /// instead of a name, or round them, still match).
    pub fn matches(self) -> Option<NamedPrimaries> {
        let close = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 0.0015 && (a.1 - b.1).abs() < 0.0015;
        NamedPrimaries::SUPPORTED.into_iter().find(|named| {
            let c = named.chromaticities();
            close(self.r, c.r) && close(self.g, c.g) && close(self.b, c.b) && close(self.w, c.w)
        })
    }
}

/// Named transfer functions, numbered as in `wp_color_manager_v1.transfer_function`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamedTransfer {
    Bt1886 = 1,
    Gamma22 = 2,
    Gamma28 = 3,
    St240 = 4,
    ExtLinear = 5,
    Log100 = 6,
    Log316 = 7,
    Xvycc = 8,
    Srgb = 9,
    ExtSrgb = 10,
    St2084Pq = 11,
    St428 = 12,
    Hlg = 13,
}

impl NamedTransfer {
    /// Advertised: the SDR curves KWin and toolkits use, plus the two HDR ones (HDR output
    /// comes later; tagging content with them already works).
    pub const SUPPORTED: [NamedTransfer; 5] = [
        NamedTransfer::Gamma22,
        NamedTransfer::Srgb,
        NamedTransfer::ExtLinear,
        NamedTransfer::St2084Pq,
        NamedTransfer::Hlg,
    ];

    pub fn from_u32(value: u32) -> Option<Self> {
        Self::SUPPORTED.into_iter().find(|t| *t as u32 == value)
    }

    /// The protocol's default luminances for this curve: (min, max, reference) in cd/m².
    pub fn default_luminances(self) -> Luminances {
        match self {
            NamedTransfer::St2084Pq => Luminances { min: 0.005, max: 10000.0, reference: 203.0 },
            NamedTransfer::Hlg => Luminances { min: 0.005, max: 1000.0, reference: 203.0 },
            _ => Luminances { min: 0.2, max: 80.0, reference: 80.0 },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Transfer {
    Named(NamedTransfer),
    /// `set_tf_power`: exponent × 10000.
    Power(u32),
}

/// Transfer function luminances in cd/m².
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Luminances {
    pub min: f64,
    pub max: f64,
    pub reference: f64,
}

impl Luminances {
    /// From `set_luminances`: min in 1/10000 cd/m², max and reference in cd/m². The protocol
    /// requires max > min and reference > min.
    pub fn from_protocol(min: u32, max: u32, reference: u32) -> Option<Self> {
        let l = Luminances { min: min as f64 / 10000.0, max: max as f64, reference: reference as f64 };
        (l.max > l.min && l.reference > l.min).then_some(l)
    }

    pub fn to_protocol(self) -> (u32, u32, u32) {
        ((self.min * 10000.0).round() as u32, self.max.round() as u32, self.reference.round() as u32)
    }
}

/// A complete image description.
#[derive(Clone, Debug, PartialEq)]
pub struct Description {
    pub primaries: Chromaticities,
    /// Set when the client (or we) named the primaries.
    pub named_primaries: Option<NamedPrimaries>,
    pub transfer: Transfer,
    pub luminances: Luminances,
    pub mastering_primaries: Option<Chromaticities>,
    /// (min, max) in cd/m².
    pub mastering_luminance: Option<(f64, f64)>,
    pub max_cll: Option<u32>,
    pub max_fall: Option<u32>,
}

impl Description {
    /// What we ask clients to render: SDR in `primaries` with KWin's gamma 2.2, at the
    /// protocol's default SDR luminances (so sRGB content maps 1:1, only the gamut grows).
    pub fn sdr(primaries: NamedPrimaries) -> Self {
        let transfer = NamedTransfer::Gamma22;
        let luminances = transfer.default_luminances();
        Description {
            primaries: primaries.chromaticities(),
            named_primaries: Some(primaries),
            transfer: Transfer::Named(transfer),
            luminances,
            mastering_primaries: Some(primaries.chromaticities()),
            mastering_luminance: Some((luminances.min, luminances.max)),
            max_cll: None,
            max_fall: None,
        }
    }

    pub fn gamut(&self) -> Option<NamedPrimaries> {
        self.named_primaries.or_else(|| self.primaries.matches())
    }
}

/// BT.2408's reference white: the luminance SDR content is shown at within HDR (cd/m²). We
/// describe HDR outputs relative to it, so SDR stays where it is and only highlights go above.
pub const SDR_REFERENCE_WHITE: f64 = 203.0;

/// What Android reports about the screen (`Display.getHdrCapabilities`, `getHdrSdrRatio`).
/// Values come straight from the device; some report 0, negative or NaN for "unknown".
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HdrCapabilities {
    /// HDR10 / HDR10+ / HLG / Dolby Vision in `getSupportedHdrTypes`.
    pub hdr_types: u32,
    /// Desired max luminance (peak), cd/m².
    pub max_luminance: f64,
    /// Desired min luminance, cd/m².
    pub min_luminance: f64,
    /// The current HDR/SDR ratio (Android 14+). It only rises while something on screen asks
    /// for HDR, so it says what's shown now, not what the screen can do: logged, not used.
    pub hdr_sdr_ratio: Option<f64>,
    /// The highest HDR/SDR ratio the screen can reach (Android 15+): its HDR capability.
    pub highest_hdr_sdr_ratio: Option<f64>,
}

impl HdrCapabilities {
    /// How far above SDR white this screen can go, or `None` if it can't show HDR: the larger
    /// of Android's highest HDR/SDR ratio and the peak over reference white (whichever the
    /// device reports; "desired" peaks are often conservative). No upper limit: a screen
    /// reporting 12000 cd/m² gets all of it.
    pub fn headroom(&self) -> Option<f64> {
        if self.hdr_types == 0 {
            return None;
        }
        let valid = |v: f64| v.is_finite() && v > 0.0;
        let from_ratio = self.highest_hdr_sdr_ratio.filter(|r| valid(*r));
        let from_peak = valid(self.max_luminance).then(|| self.max_luminance / SDR_REFERENCE_WHITE);
        let headroom = match (from_ratio, from_peak) {
            (Some(a), Some(b)) => a.max(b),
            (a, b) => a.or(b)?,
        };
        (headroom > 1.01).then_some(headroom)
    }
}

impl Description {
    /// What we ask clients to render for an HDR screen: `primaries`, KWin's gamma 2.2, SDR
    /// white at the reference luminance and room above it up to the screen's headroom.
    /// `None` when the screen can't show HDR.
    pub fn hdr(primaries: NamedPrimaries, caps: &HdrCapabilities) -> Option<Self> {
        let headroom = caps.headroom()?;
        let min = if caps.min_luminance.is_finite() && caps.min_luminance > 0.0 {
            caps.min_luminance.min(0.2)
        } else {
            0.005
        };
        let max = SDR_REFERENCE_WHITE * headroom;
        Some(Description {
            primaries: primaries.chromaticities(),
            named_primaries: Some(primaries),
            transfer: Transfer::Named(NamedTransfer::Gamma22),
            luminances: Luminances { min, max, reference: SDR_REFERENCE_WHITE },
            mastering_primaries: Some(primaries.chromaticities()),
            mastering_luminance: Some((min, max)),
            max_cll: None,
            max_fall: None,
        })
    }

    pub fn is_hdr(&self) -> bool {
        self.luminances.max > self.luminances.reference * 1.01
    }
}

/// A gamma 2.2 value in `l`'s range (as KWin encodes: 0 = min, 1 = max luminance) as linear
/// light relative to reference white, for an extended-range window where 1.0 is SDR white.
pub fn gamma22_to_relative(encoded: f64, l: Luminances) -> f64 {
    (l.min + (l.max - l.min) * encoded.max(0.0).powf(2.2)) / l.reference
}

type Mat3 = [[f64; 3]; 3];

fn mul(a: &Mat3, b: &Mat3) -> Mat3 {
    let mut m = [[0.0; 3]; 3];
    for (i, row) in m.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    m
}

fn invert(m: &Mat3) -> Mat3 {
    let [[a, b, c], [d, e, f], [g, h, i]] = *m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    [
        [(e * i - f * h) / det, (c * h - b * i) / det, (b * f - c * e) / det],
        [(f * g - d * i) / det, (a * i - c * g) / det, (c * d - a * f) / det],
        [(d * h - e * g) / det, (b * g - a * h) / det, (a * e - b * d) / det],
    ]
}

impl Chromaticities {
    /// Linear RGB in these primaries to CIE XYZ (white at Y = 1).
    pub fn rgb_to_xyz(self) -> Mat3 {
        let xyz = |(x, y): (f64, f64)| [x / y, 1.0, (1.0 - x - y) / y];
        let (r, g, b, w) = (xyz(self.r), xyz(self.g), xyz(self.b), xyz(self.w));
        let m = [[r[0], g[0], b[0]], [r[1], g[1], b[1]], [r[2], g[2], b[2]]];
        let inv = invert(&m);
        let s: Vec<f64> = (0..3).map(|i| (0..3).map(|k| inv[i][k] * w[k]).sum()).collect();
        [
            [m[0][0] * s[0], m[0][1] * s[1], m[0][2] * s[2]],
            [m[1][0] * s[0], m[1][1] * s[1], m[1][2] * s[2]],
            [m[2][0] * s[0], m[2][1] * s[1], m[2][2] * s[2]],
        ]
    }

    /// Linear RGB in these primaries to linear RGB in `target` (no white-point adaptation:
    /// every primary set we take has a D65 white except DCI-P3, which nobody renders in).
    pub fn conversion_to(self, target: Chromaticities) -> Mat3 {
        mul(&invert(&target.rgb_to_xyz()), &self.rgb_to_xyz())
    }
}

/// How the HDR pass turns the composed frame into linear light relative to SDR white, in the
/// frame's target primaries (`HdrFrame`): the shader's uniforms (see `hdr_pass` in the Wayland
/// backend).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Decode {
    /// `true`: gamma 2.2 over `luminances` (KWin); `false`: the sRGB curve, 1.0 = SDR white.
    pub gamma22: bool,
    pub luminances: Luminances,
    /// Linear source RGB to linear target RGB, row-major.
    pub to_target: Mat3,
}

/// How an HDR-mode frame is encoded and tagged for Android.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HdrFrame {
    /// The primaries the frame is converted to.
    pub primaries: NamedPrimaries,
    /// The buffer's Android dataspace.
    pub dataspace: i32,
    /// `Some(nits)`: PQ-encoded, with SDR white at `nits`; `None`: linear, 1.0 = SDR white.
    pub pq_white: Option<f64>,
}

impl HdrFrame {
    /// For a frame whose content needs `headroom` × SDR white (1 = SDR).
    ///
    /// SDR frames: linear Display P3, extended range (a 16-bit float buffer, as before).
    /// Frames with HDR content: BT.2020 with the PQ curve (HDR10's encoding), SDR white at
    /// 203 cd/m² (ITU-R BT.2408). Every Android compositor treats PQ layers as HDR and lets
    /// the screen brighten for them; some don't for float extended-range layers, whatever
    /// HDR/SDR ratio comes with them, though Android 14+ is meant to (`getHdrRenderType`).
    pub fn for_headroom(headroom: f64) -> Self {
        if headroom > 1.0 {
            HdrFrame {
                primaries: NamedPrimaries::Bt2020,
                dataspace: dataspace::BT2020_PQ,
                pq_white: Some(SDR_REFERENCE_WHITE),
            }
        } else {
            HdrFrame {
                primaries: NamedPrimaries::DisplayP3,
                dataspace: dataspace::EXTENDED_LINEAR_P3,
                pq_white: None,
            }
        }
    }
}

/// The PQ curve (SMPTE ST 2084): absolute luminance in cd/m² to a 0–1 signal. The HDR shader
/// does the same in GLSL (`hdr_pass`).
pub fn pq_encode(nits: f64) -> f64 {
    const M1: f64 = 0.1593017578125;
    const M2: f64 = 78.84375;
    const C1: f64 = 0.8359375;
    const C2: f64 = 18.8515625;
    const C3: f64 = 18.6875;
    let y = (nits / 10000.0).clamp(0.0, 1.0).powf(M1);
    ((C1 + C2 * y) / (1.0 + C3 * y)).powf(M2)
}

impl Decode {
    /// For content in `description` (untagged content is sRGB), converted to `target`.
    pub fn for_content(description: Option<&Description>, target: NamedPrimaries) -> Self {
        let target = target.chromaticities();
        match description {
            Some(d) if d.transfer == Transfer::Named(NamedTransfer::Gamma22) => Decode {
                gamma22: true,
                luminances: d.luminances,
                to_target: d.primaries.conversion_to(target),
            },
            // sRGB curve: treat sRGB-encoded content (and anything we can't decode yet) as SDR.
            Some(d) => Decode {
                gamma22: false,
                luminances: NamedTransfer::Srgb.default_luminances(),
                to_target: d.primaries.conversion_to(target),
            },
            None => Decode {
                gamma22: false,
                luminances: NamedTransfer::Srgb.default_luminances(),
                to_target: NamedPrimaries::Srgb.chromaticities().conversion_to(target),
            },
        }
    }

    /// The headroom this content needs: its mastering peak (KWin sends what the frame's content
    /// actually reaches) over reference white, at least 1 (SDR) and at most `available`.
    pub fn needed_headroom(description: Option<&Description>, available: f64) -> f64 {
        let Some(d) = description else { return 1.0 };
        let peak = d.mastering_luminance.map(|(_, max)| max).unwrap_or(d.luminances.max);
        (peak / d.luminances.reference).clamp(1.0, available.max(1.0))
    }
}

/// The parameters a client sets on `wp_image_description_creator_params_v1`.
#[derive(Clone, Debug, Default)]
pub struct Params {
    pub transfer: Option<Transfer>,
    pub primaries: Option<(Chromaticities, Option<NamedPrimaries>)>,
    pub luminances: Option<Luminances>,
    pub mastering_primaries: Option<Chromaticities>,
    pub mastering_luminance: Option<(f64, f64)>,
    pub max_cll: Option<u32>,
    pub max_fall: Option<u32>,
}

impl Params {
    /// `None` when the transfer function or the primaries are missing (`incomplete_set`).
    pub fn build(self) -> Option<Description> {
        let transfer = self.transfer?;
        let (primaries, named_primaries) = self.primaries?;
        let luminances = self.luminances.unwrap_or(match transfer {
            Transfer::Named(t) => t.default_luminances(),
            Transfer::Power(_) => NamedTransfer::Gamma22.default_luminances(),
        });
        Some(Description {
            primaries,
            named_primaries,
            transfer,
            luminances,
            mastering_primaries: self.mastering_primaries,
            mastering_luminance: self.mastering_luminance,
            max_cll: self.max_cll,
            max_fall: self.max_fall,
        })
    }
}

/// Android `ADataSpace` values (android/data_space.h).
pub mod dataspace {
    pub const UNKNOWN: i32 = 0;
    pub const STANDARD_BT709: i32 = 1 << 16;
    pub const STANDARD_BT2020: i32 = 6 << 16;
    pub const STANDARD_DCI_P3: i32 = 10 << 16;
    pub const TRANSFER_LINEAR: i32 = 1 << 22;
    pub const TRANSFER_SRGB: i32 = 2 << 22;
    pub const TRANSFER_GAMMA2_2: i32 = 4 << 22;
    pub const RANGE_FULL: i32 = 1 << 27;
    pub const RANGE_EXTENDED: i32 = 3 << 27;
    /// `ADATASPACE_DISPLAY_P3`.
    pub const DISPLAY_P3: i32 = STANDARD_DCI_P3 | TRANSFER_SRGB | RANGE_FULL;
    /// Linear Display P3 where 1.0 is SDR white and above it is HDR: for a float (FP16) window.
    pub const EXTENDED_LINEAR_P3: i32 = STANDARD_DCI_P3 | TRANSFER_LINEAR | RANGE_EXTENDED;
    pub const TRANSFER_ST2084: i32 = 7 << 22;
    /// HDR frames (HDR10's encoding): every Android compositor treats these as HDR.
    pub const BT2020_PQ: i32 = STANDARD_BT2020 | TRANSFER_ST2084 | RANGE_FULL;
}

/// The Android dataspace for buffers holding content in `description`, for an SDR window.
/// `UNKNOWN` (shown as sRGB, today's behavior) for sRGB content and for anything Android
/// can't take yet: HDR curves need a float or 10-bit HDR window, which comes later.
pub fn sdr_dataspace(description: Option<&Description>) -> i32 {
    use dataspace::*;
    let Some(d) = description else { return UNKNOWN };
    let transfer = match d.transfer {
        Transfer::Named(NamedTransfer::Gamma22) => TRANSFER_GAMMA2_2,
        Transfer::Named(NamedTransfer::Srgb) => TRANSFER_SRGB,
        _ => return UNKNOWN,
    };
    // An SDR window can't show more than reference white.
    if d.luminances.max > d.luminances.reference * 1.01 {
        return UNKNOWN;
    }
    match d.gamut() {
        Some(NamedPrimaries::DisplayP3) => STANDARD_DCI_P3 | transfer | RANGE_FULL,
        Some(NamedPrimaries::Bt2020) => STANDARD_BT2020 | transfer | RANGE_FULL,
        _ => UNKNOWN,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_primaries_round_trip_through_coordinates() {
        for named in NamedPrimaries::SUPPORTED {
            let coords = Chromaticities::from_protocol(named.chromaticities().to_protocol());
            assert_eq!(coords.matches(), Some(named), "{named:?}");
        }
    }

    #[test]
    fn dci_and_display_p3_differ_only_in_white() {
        assert_ne!(NamedPrimaries::DciP3.chromaticities().matches(), Some(NamedPrimaries::DisplayP3));
    }

    #[test]
    fn luminances_follow_the_protocol_units_and_rules() {
        let l = Luminances::from_protocol(2000, 80, 80).unwrap();
        assert_eq!((l.min, l.max, l.reference), (0.2, 80.0, 80.0));
        assert_eq!(l.to_protocol(), (2000, 80, 80));
        assert!(Luminances::from_protocol(800_000, 80, 80).is_none(), "min above max");
    }

    #[test]
    fn params_need_transfer_and_primaries() {
        assert!(Params::default().build().is_none());
        let p = Params {
            transfer: Some(Transfer::Named(NamedTransfer::St2084Pq)),
            primaries: Some((NamedPrimaries::Bt2020.chromaticities(), Some(NamedPrimaries::Bt2020))),
            ..Default::default()
        };
        let d = p.build().unwrap();
        assert_eq!(d.luminances, NamedTransfer::St2084Pq.default_luminances());
    }

    #[test]
    fn kwin_p3_output_maps_to_display_p3_with_gamma_2_2() {
        // What nested KWin tags its frames with once we prefer Display P3.
        let d = Description::sdr(NamedPrimaries::DisplayP3);
        assert_eq!(
            sdr_dataspace(Some(&d)),
            dataspace::STANDARD_DCI_P3 | dataspace::TRANSFER_GAMMA2_2 | dataspace::RANGE_FULL
        );
    }

    #[test]
    fn coordinates_without_a_name_still_map() {
        let mut d = Description::sdr(NamedPrimaries::DisplayP3);
        d.named_primaries = None;
        assert_ne!(sdr_dataspace(Some(&d)), dataspace::UNKNOWN);
    }

    #[test]
    fn srgb_untagged_and_hdr_content_keep_todays_behavior() {
        assert_eq!(sdr_dataspace(None), dataspace::UNKNOWN);
        assert_eq!(sdr_dataspace(Some(&Description::sdr(NamedPrimaries::Srgb))), dataspace::UNKNOWN);
        let mut hdr = Description::sdr(NamedPrimaries::DisplayP3);
        hdr.luminances = Luminances { min: 0.2, max: 1000.0, reference: 203.0 };
        assert_eq!(sdr_dataspace(Some(&hdr)), dataspace::UNKNOWN);
        let mut pq = Description::sdr(NamedPrimaries::Bt2020);
        pq.transfer = Transfer::Named(NamedTransfer::St2084Pq);
        assert_eq!(sdr_dataspace(Some(&pq)), dataspace::UNKNOWN);
    }

    #[test]
    fn display_p3_constant_matches_the_ndk() {
        assert_eq!(dataspace::DISPLAY_P3, 143261696);
    }
    #[test]
    fn no_hdr_without_hdr_types_or_headroom() {
        assert_eq!(HdrCapabilities::default().headroom(), None);
        let sdr_bright = HdrCapabilities { hdr_types: 1, max_luminance: 150.0, ..Default::default() };
        assert_eq!(sdr_bright.headroom(), None);
        let nan = HdrCapabilities { hdr_types: 1, max_luminance: f64::NAN, ..Default::default() };
        assert_eq!(nan.headroom(), None);
    }

    #[test]
    fn headroom_uses_the_screens_capability_and_has_no_ceiling() {
        // Seen on a real device: the live ratio reads 1.0 with no HDR on screen; it's ignored.
        let idle = HdrCapabilities { hdr_types: 0b11100, max_luminance: 450.0, hdr_sdr_ratio: Some(1.0), ..Default::default() };
        assert!((idle.headroom().unwrap() - 450.0 / 203.0).abs() < 1e-9);
        // The highest ratio wins when it's larger than the (conservative) desired peak.
        let ratio = HdrCapabilities { highest_hdr_sdr_ratio: Some(8.0), ..idle };
        assert_eq!(ratio.headroom(), Some(8.0));
        // A very bright screen: all of it, no cap.
        let bright = HdrCapabilities { hdr_types: 1, max_luminance: 12000.0, ..Default::default() };
        assert!((bright.headroom().unwrap() - 12000.0 / 203.0).abs() < 1e-9);
    }

    #[test]
    fn hdr_description_keeps_sdr_at_reference_white() {
        let caps = HdrCapabilities { hdr_types: 1, max_luminance: 12000.0, min_luminance: 0.0005, ..Default::default() };
        let d = Description::hdr(NamedPrimaries::DisplayP3, &caps).unwrap();
        assert!(d.is_hdr());
        assert_eq!(d.luminances.reference, SDR_REFERENCE_WHITE);
        assert!((d.luminances.max - 12000.0).abs() < 1e-6);
        assert_eq!(d.luminances.min, 0.0005);
        // Valid for the protocol: max and reference above min.
        let (min, max, reference) = d.luminances.to_protocol();
        assert!(Luminances::from_protocol(min, max, reference).is_some());
        // An SDR window must not claim it.
        assert_eq!(sdr_dataspace(Some(&d)), dataspace::UNKNOWN);
    }

    #[test]
    fn gamma22_relative_hits_reference_and_peak() {
        let l = Luminances { min: 0.0, max: 812.0, reference: 203.0 };
        assert!((gamma22_to_relative(1.0, l) - 4.0).abs() < 1e-9);
        let at_reference = (203.0f64 / 812.0).powf(1.0 / 2.2);
        assert!((gamma22_to_relative(at_reference, l) - 1.0).abs() < 1e-9);
        assert_eq!(gamma22_to_relative(-0.1, l), 0.0);
    }

    #[test]
    fn extended_linear_p3_matches_the_ndk_bits() {
        // ADATASPACE_STANDARD_DCI_P3 | ADATASPACE_TRANSFER_LINEAR | ADATASPACE_RANGE_EXTENDED
        assert_eq!(dataspace::EXTENDED_LINEAR_P3, (10 << 16) | (1 << 22) | (3 << 27));
    }
    #[test]
    fn srgb_to_display_p3_matches_the_published_matrix() {
        let m = NamedPrimaries::Srgb.chromaticities().conversion_to(NamedPrimaries::DisplayP3.chromaticities());
        let expected = [[0.8225, 0.1774, 0.0], [0.0332, 0.9669, 0.0], [0.0171, 0.0724, 0.9108]];
        for i in 0..3 {
            for j in 0..3 {
                assert!((m[i][j] - expected[i][j]).abs() < 0.0015, "{i},{j}: {} vs {}", m[i][j], expected[i][j]);
            }
            // White stays white.
            assert!((m[i].iter().sum::<f64>() - 1.0).abs() < 1e-6);
        }
    }

    #[test]
    fn p3_to_p3_is_identity() {
        let p3 = NamedPrimaries::DisplayP3.chromaticities();
        let m = p3.conversion_to(p3);
        for i in 0..3 {
            for j in 0..3 {
                assert!((m[i][j] - if i == j { 1.0 } else { 0.0 }).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn headroom_follows_the_frames_content() {
        let caps = HdrCapabilities { hdr_types: 4, highest_hdr_sdr_ratio: Some(3.0), ..Default::default() };
        let mut d = Description::hdr(NamedPrimaries::DisplayP3, &caps).unwrap();
        // KWin tags a frame with only SDR content with mastering max = reference white.
        d.mastering_luminance = Some((d.luminances.min, d.luminances.reference));
        assert_eq!(Decode::needed_headroom(Some(&d), 3.0), 1.0);
        d.mastering_luminance = Some((d.luminances.min, 2.0 * d.luminances.reference));
        assert!((Decode::needed_headroom(Some(&d), 3.0) - 2.0).abs() < 1e-9);
        d.mastering_luminance = Some((d.luminances.min, 10.0 * d.luminances.reference));
        assert_eq!(Decode::needed_headroom(Some(&d), 3.0), 3.0);
        assert_eq!(Decode::needed_headroom(None, 3.0), 1.0);
    }

    #[test]
    fn untagged_content_decodes_as_srgb() {
        let d = Decode::for_content(None, NamedPrimaries::DisplayP3);
        assert!(!d.gamma22);
        assert!((d.to_target[0][0] - 0.8225).abs() < 0.0015);
    }

    #[test]
    fn hdr_frames_are_pq_and_sdr_frames_stay_linear_p3() {
        let sdr = HdrFrame::for_headroom(1.0);
        assert_eq!((sdr.primaries, sdr.dataspace, sdr.pq_white), (NamedPrimaries::DisplayP3, dataspace::EXTENDED_LINEAR_P3, None));
        let hdr = HdrFrame::for_headroom(3.0);
        assert_eq!((hdr.primaries, hdr.pq_white), (NamedPrimaries::Bt2020, Some(203.0)));
        // Android's HAL_DATASPACE_BT2020_PQ.
        assert_eq!(hdr.dataspace, 0x9c60000);
    }

    #[test]
    fn pq_matches_published_values() {
        // SMPTE ST 2084 reference points.
        assert!(pq_encode(0.0).abs() < 1e-6);
        assert!((pq_encode(10000.0) - 1.0).abs() < 1e-9);
        assert!((pq_encode(100.0) - 0.5081).abs() < 0.0005);
        assert!((pq_encode(203.0) - 0.5807).abs() < 0.0005);
        assert!((pq_encode(1000.0) - 0.7518).abs() < 0.0005);
    }

    #[test]
    fn white_stays_white_in_either_target() {
        for target in [NamedPrimaries::DisplayP3, NamedPrimaries::Bt2020] {
            let m = Decode::for_content(None, target).to_target;
            for row in m {
                assert!((row.iter().sum::<f64>() - 1.0).abs() < 1e-6);
            }
        }
    }
}
