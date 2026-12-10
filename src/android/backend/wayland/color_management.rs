//! wp_color_management_v1: tells clients which color space to render in and records the
//! description each one tags its surface with (see `crate::core::color`).
//!
//! Nested KWin (6.3+) uses it on its host: it renders in the container primaries and
//! luminances of the description we prefer, then tags its frames with the description they
//! are in. The renderer turns that into the Android window's dataspace. Clients that don't use
//! the protocol (gamescope without it, X apps through Xwayland) stay untagged and are shown
//! as sRGB, exactly as before.

use super::compositor::State;
use crate::core::color::{
    Chromaticities, Description, Luminances, NamedPrimaries, NamedTransfer, Params, Transfer,
};
use smithay::reexports::wayland_server::{
    protocol::wl_surface::WlSurface, Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch,
    New, Resource, WEnum, Weak,
};
use smithay::wayland::compositor::{with_states, Cacheable};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use wayland_protocols::wp::color_management::v1::server::{
    wp_color_management_output_v1::{self, WpColorManagementOutputV1},
    wp_color_management_surface_feedback_v1::{self, WpColorManagementSurfaceFeedbackV1},
    wp_color_management_surface_v1::{self, WpColorManagementSurfaceV1},
    wp_color_manager_v1::{self, WpColorManagerV1},
    wp_image_description_creator_params_v1::{self, WpImageDescriptionCreatorParamsV1},
    wp_image_description_info_v1::{self, WpImageDescriptionInfoV1},
    wp_image_description_v1::{self, WpImageDescriptionV1},
};

/// `run-as <package> touch files/no-wide-color` before the app starts turns this off (no
/// color management global, 8-bit buffers only, untagged sRGB windows), to rule it out when
/// something looks wrong.
pub fn enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        let off = crate::android::utils::application_context::get_application_context()
            .data_dir
            .join("no-wide-color")
            .exists();
        if off {
            log::info!("color: wide color and 10-bit turned off (files/no-wide-color)");
        }
        !off
    })
}

/// Identities tell clients whether two descriptions are the same; ours are unique per object.
static NEXT_IDENTITY: AtomicU32 = AtomicU32::new(1);

fn next_identity() -> u32 {
    NEXT_IDENTITY.fetch_add(1, Ordering::Relaxed)
}

/// Compositor-wide state: the description we would like clients to render in, and who to
/// tell when it changes.
pub struct ColorManagementState {
    preferred: Arc<Description>,
    preferred_identity: u32,
    feedbacks: Vec<WpColorManagementSurfaceFeedbackV1>,
    outputs: Vec<WpColorManagementOutputV1>,
    /// Information objects to fill after the current dispatch: their last event (`done`)
    /// destroys them, and wayland-backend panics if an object dies inside the request that
    /// created it.
    pending_information: Vec<(WpImageDescriptionInfoV1, Arc<Description>)>,
}

impl ColorManagementState {
    pub fn new(dh: &DisplayHandle) -> Self {
        if enabled() {
            dh.create_global::<State, WpColorManagerV1, ()>(1, ());
        }
        ColorManagementState {
            preferred: Arc::new(Description::sdr(NamedPrimaries::Srgb)),
            preferred_identity: next_identity(),
            feedbacks: Vec::new(),
            outputs: Vec::new(),
            pending_information: Vec::new(),
        }
    }

    pub fn preferred(&self) -> &Arc<Description> {
        &self.preferred
    }

    /// Send the information requested during the last dispatch. Returns whether anything was
    /// sent (the caller flushes clients).
    pub fn send_pending_information(&mut self) -> bool {
        let pending = std::mem::take(&mut self.pending_information);
        let sent = !pending.is_empty();
        for (info, description) in pending {
            if info.is_alive() {
                send_information(&info, &description);
            }
        }
        sent
    }

    /// Ask clients to render in `description` from now on (e.g. when the window moves to a
    /// display with a different gamut). Does nothing if it's unchanged.
    pub fn set_preferred(&mut self, description: Description) {
        if *self.preferred == description {
            return;
        }
        log::info!(
            "color: preferring {:?} primaries, {:?}, {:.1}-{:.0} cd/m² (reference {:.0})",
            description.gamut(),
            description.transfer,
            description.luminances.min,
            description.luminances.max,
            description.luminances.reference
        );
        self.preferred = Arc::new(description);
        self.preferred_identity = next_identity();
        self.feedbacks.retain(|feedback| feedback.is_alive());
        for feedback in &self.feedbacks {
            feedback.preferred_changed(self.preferred_identity);
        }
        self.outputs.retain(|output| output.is_alive());
        for output in &self.outputs {
            output.image_description_changed();
        }
    }
}

/// Double-buffered per-surface state: the description set through wp_color_management_surface_v1.
#[derive(Clone, Debug, Default)]
pub struct ColorSurfaceState {
    pub description: Option<Arc<Description>>,
}

impl Cacheable for ColorSurfaceState {
    fn commit(&mut self, _dh: &DisplayHandle) -> Self {
        self.clone()
    }
    fn merge_into(self, into: &mut Self, _dh: &DisplayHandle) {
        *into = self;
    }
}

/// The description of the content in `root`'s surface tree: the first tagged surface, parent
/// before children. Nested KWin tags the sub-surface it draws its frames into, not its window.
pub fn tree_description(root: &WlSurface) -> Option<Arc<Description>> {
    use smithay::wayland::compositor::{with_surface_tree_downward, TraversalAction};
    let found = std::cell::RefCell::new(None);
    with_surface_tree_downward(
        root,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |_, states, _| {
            let mut found = found.borrow_mut();
            if found.is_none() {
                *found = states.cached_state.get::<ColorSurfaceState>().current().description.clone();
            }
        },
        |_, _, _| found.borrow().is_none(),
    );
    found.into_inner()
}

/// Each surface's own description in `root`'s tree (subsurfaces included), by the id its
/// render element carries: a client can tag its surfaces differently (KWin's subsurfaces
/// after a rotation), and each is decoded with its own. `None`: untagged, i.e. sRGB.
pub fn surface_descriptions(
    root: &WlSurface,
    into: &mut std::collections::HashMap<smithay::backend::renderer::element::Id, Option<Arc<Description>>>,
) {
    use smithay::wayland::compositor::{with_surface_tree_downward, TraversalAction};
    with_surface_tree_downward(
        root,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |surface, states, _| {
            let description = states.cached_state.get::<ColorSurfaceState>().current().description.clone();
            into.insert(smithay::backend::renderer::element::Id::from_wayland_resource(surface), description);
        },
        |_, _, _| true,
    );
}

/// Marks a surface that has a wp_color_management_surface_v1 (only one is allowed).
#[derive(Default)]
struct HasColorSurface(AtomicBool);

fn color_surface_flag(surface: &WlSurface, value: Option<bool>) -> bool {
    with_states(surface, |states| {
        states.data_map.insert_if_missing_threadsafe(HasColorSurface::default);
        let flag = &states.data_map.get::<HasColorSurface>().unwrap().0;
        match value {
            Some(value) => flag.swap(value, Ordering::Relaxed),
            None => flag.load(Ordering::Relaxed),
        }
    })
}

fn set_pending(surface: &WlSurface, description: Option<Arc<Description>>) {
    with_states(surface, |states| {
        states.cached_state.get::<ColorSurfaceState>().pending().description = description;
    });
}

/// User data of a wp_image_description_v1.
pub struct ImageDescriptionData {
    description: Arc<Description>,
    /// Only descriptions from the compositor (preferred, output) may be queried.
    allows_information: bool,
}

fn new_description(
    data_init: &mut DataInit<'_, State>,
    id: New<WpImageDescriptionV1>,
    description: Arc<Description>,
    allows_information: bool,
) {
    let resource = data_init.init(id, ImageDescriptionData { description, allows_information });
    resource.ready(next_identity());
}

impl GlobalDispatch<WpColorManagerV1, ()> for State {
    fn bind(
        _state: &mut Self,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<WpColorManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        use wp_color_manager_v1::{Feature, Primaries, RenderIntent, TransferFunction};
        let manager = data_init.init(resource, ());
        manager.supported_intent(RenderIntent::Perceptual);
        for feature in [
            Feature::Parametric,
            Feature::SetPrimaries,
            Feature::SetLuminances,
            Feature::SetMasteringDisplayPrimaries,
        ] {
            manager.supported_feature(feature);
        }
        for tf in NamedTransfer::SUPPORTED {
            if let Ok(tf) = TransferFunction::try_from(tf as u32) {
                manager.supported_tf_named(tf);
            }
        }
        for primaries in NamedPrimaries::SUPPORTED {
            if let Ok(primaries) = Primaries::try_from(primaries as u32) {
                manager.supported_primaries_named(primaries);
            }
        }
        manager.done();
    }
}

impl Dispatch<WpColorManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        manager: &WpColorManagerV1,
        request: wp_color_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use wp_color_manager_v1::{Error, Request};
        match request {
            Request::Destroy => {}
            Request::GetOutput { id, output: _ } => {
                let output = data_init.init(id, ());
                state.color_management_state.outputs.push(output);
            }
            Request::GetSurface { id, surface } => {
                if color_surface_flag(&surface, Some(true)) {
                    manager.post_error(Error::SurfaceExists, "the surface already has a color management surface");
                    return;
                }
                data_init.init(id, surface.downgrade());
            }
            Request::GetSurfaceFeedback { id, surface } => {
                let feedback = data_init.init(id, surface.downgrade());
                // Clients (KWin) fetch the preferred description when told it changed.
                feedback.preferred_changed(state.color_management_state.preferred_identity);
                state.color_management_state.feedbacks.push(feedback);
            }
            Request::CreateParametricCreator { obj } => {
                data_init.init(obj, Mutex::new(Params::default()));
            }
            Request::CreateIccCreator { .. } => {
                manager.post_error(Error::UnsupportedFeature, "ICC profiles are not supported");
            }
            Request::CreateWindowsScrgb { .. } => {
                manager.post_error(Error::UnsupportedFeature, "windows_scrgb is not supported");
            }
            _ => {}
        }
    }
}

impl Dispatch<WpColorManagementOutputV1, ()> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &WpColorManagementOutputV1,
        request: wp_color_management_output_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let wp_color_management_output_v1::Request::GetImageDescription { image_description } = request {
            let preferred = state.color_management_state.preferred.clone();
            new_description(data_init, image_description, preferred, true);
        }
    }
}

impl Dispatch<WpColorManagementSurfaceV1, Weak<WlSurface>> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        resource: &WpColorManagementSurfaceV1,
        request: wp_color_management_surface_v1::Request,
        surface: &Weak<WlSurface>,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        use wp_color_management_surface_v1::{Error, Request};
        let Ok(surface) = surface.upgrade() else {
            if !matches!(request, Request::Destroy) {
                resource.post_error(Error::Inert, "the surface is gone");
            }
            return;
        };
        match request {
            Request::SetImageDescription { image_description, render_intent } => {
                if !matches!(render_intent, WEnum::Value(wp_color_manager_v1::RenderIntent::Perceptual)) {
                    resource.post_error(Error::RenderIntent, "only the perceptual intent is supported");
                    return;
                }
                let Some(data) = image_description.data::<ImageDescriptionData>() else {
                    resource.post_error(Error::ImageDescription, "not a usable image description");
                    return;
                };
                set_pending(&surface, Some(data.description.clone()));
            }
            Request::UnsetImageDescription => set_pending(&surface, None),
            Request::Destroy => {
                set_pending(&surface, None);
                color_surface_flag(&surface, Some(false));
            }
            _ => {}
        }
    }
}

impl Dispatch<WpColorManagementSurfaceFeedbackV1, Weak<WlSurface>> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &WpColorManagementSurfaceFeedbackV1,
        request: wp_color_management_surface_feedback_v1::Request,
        surface: &Weak<WlSurface>,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use wp_color_management_surface_feedback_v1::{Error, Request};
        let id = match request {
            Request::GetPreferred { image_description } => image_description,
            Request::GetPreferredParametric { image_description } => image_description,
            _ => return,
        };
        if surface.upgrade().is_err() {
            resource.post_error(Error::Inert, "the surface is gone");
            return;
        }
        let preferred = state.color_management_state.preferred.clone();
        new_description(data_init, id, preferred, true);
    }
}

impl Dispatch<WpImageDescriptionCreatorParamsV1, Mutex<Params>> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        creator: &WpImageDescriptionCreatorParamsV1,
        request: wp_image_description_creator_params_v1::Request,
        params: &Mutex<Params>,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use wp_image_description_creator_params_v1::{Error, Request};
        let mut p = params.lock().unwrap();
        // Each parameter may be set once.
        macro_rules! set_once {
            ($field:expr, $value:expr) => {{
                if $field.is_some() {
                    creator.post_error(Error::AlreadySet, "parameter already set");
                    return;
                }
                $field = Some($value);
            }};
        }
        match request {
            Request::Create { image_description } => {
                let Some(description) = std::mem::take(&mut *p).build() else {
                    creator.post_error(Error::IncompleteSet, "the transfer function and primaries are required");
                    return;
                };
                new_description(data_init, image_description, Arc::new(description), false);
            }
            Request::SetTfNamed { tf } => {
                let Some(tf) = tf.into_result().ok().and_then(|tf| NamedTransfer::from_u32(tf as u32)) else {
                    creator.post_error(Error::InvalidTf, "unsupported transfer function");
                    return;
                };
                set_once!(p.transfer, Transfer::Named(tf));
            }
            Request::SetTfPower { .. } => {
                creator.post_error(Error::UnsupportedFeature, "set_tf_power is not supported");
            }
            Request::SetPrimariesNamed { primaries } => {
                let Some(named) = primaries.into_result().ok().and_then(|p| NamedPrimaries::from_u32(p as u32)) else {
                    creator.post_error(Error::InvalidPrimariesNamed, "unsupported primaries");
                    return;
                };
                set_once!(p.primaries, (named.chromaticities(), Some(named)));
            }
            Request::SetPrimaries { r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y } => {
                let c = Chromaticities::from_protocol([r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y]);
                set_once!(p.primaries, (c, None));
            }
            Request::SetLuminances { min_lum, max_lum, reference_lum } => {
                let Some(l) = Luminances::from_protocol(min_lum, max_lum, reference_lum) else {
                    creator.post_error(Error::InvalidLuminance, "max and reference must exceed min");
                    return;
                };
                set_once!(p.luminances, l);
            }
            Request::SetMasteringDisplayPrimaries { r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y } => {
                let c = Chromaticities::from_protocol([r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y]);
                set_once!(p.mastering_primaries, c);
            }
            Request::SetMasteringLuminance { min_lum, max_lum } => {
                let (min, max) = (min_lum as f64 / 10000.0, max_lum as f64);
                if max <= min {
                    creator.post_error(Error::InvalidLuminance, "max must exceed min");
                    return;
                }
                set_once!(p.mastering_luminance, (min, max));
            }
            Request::SetMaxCll { max_cll } => set_once!(p.max_cll, max_cll),
            Request::SetMaxFall { max_fall } => set_once!(p.max_fall, max_fall),
            _ => {}
        }
    }
}

impl Dispatch<WpImageDescriptionV1, ImageDescriptionData> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &WpImageDescriptionV1,
        request: wp_image_description_v1::Request,
        data: &ImageDescriptionData,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let wp_image_description_v1::Request::GetInformation { information } = request {
            if !data.allows_information {
                resource.post_error(
                    wp_image_description_v1::Error::NoInformation,
                    "only compositor descriptions can be queried",
                );
                return;
            }
            let info = data_init.init(information, ());
            state
                .color_management_state
                .pending_information
                .push((info, data.description.clone()));
        }
    }
}

impl Dispatch<WpImageDescriptionInfoV1, ()> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &WpImageDescriptionInfoV1,
        _request: wp_image_description_info_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}

fn send_information(info: &WpImageDescriptionInfoV1, d: &Description) {
    use wp_color_manager_v1::{Primaries, TransferFunction};
    let [r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y] = d.primaries.to_protocol();
    info.primaries(r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y);
    if let Some(named) = d.named_primaries.and_then(|p| Primaries::try_from(p as u32).ok()) {
        info.primaries_named(named);
    }
    match d.transfer {
        Transfer::Named(tf) => {
            if let Ok(tf) = TransferFunction::try_from(tf as u32) {
                info.tf_named(tf);
            }
        }
        Transfer::Power(eexp) => info.tf_power(eexp),
    }
    let (min, max, reference) = d.luminances.to_protocol();
    info.luminances(min, max, reference);
    let [r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y] = d.mastering_primaries.unwrap_or(d.primaries).to_protocol();
    info.target_primaries(r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y);
    let (target_min, target_max) = d.mastering_luminance.unwrap_or((d.luminances.min, d.luminances.max));
    info.target_luminance((target_min * 10000.0).round() as u32, target_max.round() as u32);
    if let Some(max_cll) = d.max_cll {
        info.target_max_cll(max_cll);
    }
    if let Some(max_fall) = d.max_fall {
        info.target_max_fall(max_fall);
    }
    info.done();
}
