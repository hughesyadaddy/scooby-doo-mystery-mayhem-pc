//! Wave 0 split of game.rs: cameras, Hor+ aspect viewports, the render target and the stencil camera /
//! occluder / particle-mask passes. Moved verbatim from game.rs (zero behavioural change).
#[allow(unused_imports)]
use crate::*;
#[derive(Component)]
pub(crate) struct GameCam;
#[derive(Component)]
pub(crate) struct OverlayCam;
/// WP-G1: screen-space cameras kept at the PS2 4:3 inside the (Hor+) game view
#[derive(Component)]
pub(crate) struct HudCam;
/// WP-G1: output aspect policy. `aspect` None = follow the target (auto).
/// WP-G1: overlay (EFSpriteMgr) width in PS2 screen units (640 = 4:3)
#[derive(Resource)]
pub(crate) struct OverlayWidth(pub(crate) f32);
#[derive(Resource)]
pub(crate) struct ViewAspect {
    pub(crate) aspect: Option<f32>,
    /// viewports applied (windowed, or --aspect/--res given)
    pub(crate) active: bool,
    pub(crate) res: Option<(u32, u32)>,
    pub(crate) rt: bool,
}

/// largest `aspect` rect centered in `size` (x, y, w, h)
pub(crate) fn fit_rect(size: UVec2, x0: u32, y0: u32, aspect: f32) -> (UVec2, UVec2) {
    let (w, h) = (size.x as f32, size.y as f32);
    let (fw, fh) = if w / h > aspect { (h * aspect, h) } else { (w, w / aspect) };
    let (fw, fh) = (fw.round().max(1.0) as u32, fh.round().max(1.0) as u32);
    (UVec2::new(x0 + (size.x - fw.min(size.x)) / 2, y0 + (size.y - fh.min(size.y)) / 2), UVec2::new(fw.min(size.x), fh.min(size.y)))
}

/// WP-G1: Hor+ viewports. Game view = the requested aspect fitted in the target (auto = whole
/// target); the HUD / sprite / movie cameras = a centered 4:3 inside it (the PS2 screen is shown
/// at 4:3). The engine frustum is widened by the horizontal growth so side objects are not culled.
pub(crate) fn apply_aspect(world: &mut World) {
    let Some(aspect) = world.get_resource::<ViewAspect>().filter(|v| v.active).map(|v| v.aspect) else { return };
    let size = match world.get_resource::<Target>() {
        Some(t) => world.resource::<Assets<Image>>().get(&t.0).map(|i| i.size()),
        None => world.query::<&Window>().iter(world).next().map(|w| w.physical_size()),
    };
    let Some(size) = size.filter(|s| s.x > 0 && s.y > 0) else { return };
    let (gp, gs) = match aspect {
        Some(a) => fit_rect(size, 0, 0, a),
        None => (UVec2::ZERO, size),
    };
    let (hp, hs) = fit_rect(gs, gp.x, gp.y, 4.0 / 3.0);
    let set = |c: &mut Camera, p: UVec2, s: UVec2| {
        if c.viewport.as_ref().map(|v| (v.physical_position, v.physical_size)) != Some((p, s)) {
            c.viewport = Some(bevy::camera::Viewport { physical_position: p, physical_size: s, ..default() });
        }
    };
    for mut c in world.query_filtered::<&mut Camera, With<GameCam>>().iter_mut(world) {
        set(&mut c, gp, gs);
    }
    for mut c in world.query_filtered::<&mut Camera, With<HudCam>>().iter_mut(world) {
        set(&mut c, hp, hs);
    }
    // EFSpriteMgr overlay: the whole game rect, PS2 units unscaled (640 units = the 4:3 width) so
    // the sprites stay 4:3-correct around the centre; full-screen-wide sprites are widened in draw_sprites
    let view_aspect = gs.x as f32 / gs.y as f32;
    let ow = SCREEN.0 as f32 * view_aspect * 0.75;
    world.insert_resource(OverlayWidth(ow));
    for (mut c, mut p) in world.query_filtered::<(&mut Camera, &mut Projection), With<OverlayCam>>().iter_mut(world) {
        set(&mut c, gp, gs);
        if let Projection::Orthographic(o) = &mut *p {
            if !matches!(o.scaling_mode, ScalingMode::Fixed { width, .. } if width == ow) {
                o.scaling_mode = ScalingMode::Fixed { width: ow, height: SCREEN.1 as f32 };
            }
        }
    }
    // horizontal tan of the Hor+ view vs the camera view window x
    if let Some(mut g) = world.get_resource_mut::<Game>() {
        let mut changed = false;
        for c in g.rt.gfx.cameras.cameras.iter_mut().flatten() {
            let [vx, vy] = c.rw.view_window;
            if vx > 0.0 && vy > 0.0 {
                let s = (vy * view_aspect / vx).max(1.0);
                if (s - f32::from_bits(scooby_recomp::engine::camera::FRUSTUM_HSCALE.load(std::sync::atomic::Ordering::Relaxed))).abs() > 1e-4 {
                    scooby_recomp::engine::camera::set_frustum_hscale(s);
                    changed = true;
                }
            }
        }
        if changed {
            g.rt.gfx.cameras.cameras.iter_mut().flatten().for_each(|c| c.frustum_dirty = 1);
        }
    }
}

/// WP-G1 `--rt`. Bevy Solari is not usable on this renderer (see recomp/GFX_G1.md): it needs
/// meshes with exactly position/normal/uv0/tangent (no vertex colour) and lit deferred
/// StandardMaterials, while the PS2 port draws prelit vertex-coloured unlit/CPU-lit materials.
/// The closest working option: HDR + bloom + FXAA + contrast-adaptive sharpening on the game camera.
#[cfg(feature = "rt")]
pub(crate) fn rt_camera(c: &mut EntityCommands) {
    c.insert((
        bevy::camera::Hdr,
        bevy::post_process::bloom::Bloom { intensity: 0.12, ..bevy::post_process::bloom::Bloom::NATURAL },
        bevy::anti_alias::fxaa::Fxaa::default(),
        bevy::anti_alias::contrast_adaptive_sharpening::ContrastAdaptiveSharpening { enabled: true, sharpening_strength: 0.4, ..default() },
    ));
}
#[derive(Resource)]
pub(crate) struct Target(pub(crate) Handle<Image>);

pub(crate) fn setup_cameras(mut commands: Commands, mut images: ResMut<Assets<Image>>, game: Res<Game>, view: Res<ViewAspect>) {
    let (tw, th) = view.res.unwrap_or_else(|| match view.aspect {
        Some(a) => (((896.0 * a).round() as u32), 896),
        None => (1280, 896),
    });
    let target = (!game.audio).then(|| {
        let mut img = Image::new_target_texture(tw, th, TextureFormat::Rgba8UnormSrgb, None);
        img.texture_descriptor.usage |= TextureUsages::COPY_SRC;
        images.add(img)
    });
    let mut c = commands.spawn((Camera3d::default(), Tonemapping::None, GameCam, Transform::from_xyz(0.0, 10.0, 20.0).looking_at(Vec3::ZERO, Vec3::Y)));
    c.insert(Projection::Perspective(PerspectiveProjection { fov: 60f32.to_radians(), near: 0.1, far: 2000.0, ..default() }));
    if let Some(h) = &target {
        c.insert(RenderTarget::Image(h.clone().into()));
    }
    #[cfg(feature = "rt")]
    if view.rt {
        rt_camera(&mut c);
    }
    // P22: GAME_RTGI=1 (feature `solari`) raytraced GI on the game camera
    #[cfg(feature = "solari")]
    let rtgi = scooby_recomp::engine::gfx::rtgi::requested();
    #[cfg(feature = "solari")]
    if rtgi {
        c.insert(scooby_recomp::engine::gfx::rtgi::camera());
    }
    // EFSpriteMgr_BC screen-space batches (640x448 PS2 screen) on a second, orthographic pass
    let mut o = commands.spawn((
        Camera3d::default(),
        Camera { order: 1, clear_color: ClearColorConfig::None, ..default() },
        Tonemapping::None,
        OverlayCam,
        RenderLayers::layer(1),
        Projection::Orthographic(OrthographicProjection { scaling_mode: ScalingMode::Fixed { width: SCREEN.0 as f32, height: SCREEN.1 as f32 }, near: 0.0, far: 100.0, ..OrthographicProjection::default_3d() }),
        Transform::from_xyz(0.0, 0.0, 50.0),
    ));
    if let Some(h) = &target {
        o.insert(RenderTarget::Image(h.clone().into()));
    }
    // cameras sharing a target must share the HDR main texture
    if view.rt && cfg!(feature = "rt") {
        o.insert(bevy::camera::Hdr);
    }
    #[cfg(feature = "solari")]
    if rtgi {
        o.insert(scooby_recomp::engine::gfx::rtgi::companion());
    }
    if let Some(h) = &target {
        commands.insert_resource(Target(h.clone()));
    }
    // J7: the HUD camera of EFHudMgr (view window 1.0 x 0.75 -> x [-0.5,0.5], y [-0.4375,0.4375],
    // parallel) for the EFHud3DWindow clumps: camera at the origin looking down +z, screen-left = +x
    // (EFHud3DWindow_SP::SpecificRender: x = -(cx/w - 0.5), y = -(cy/h - 0.5) * 0.875, z = priority)
    let mut hc = commands.spawn((
        Camera3d::default(),
        Camera { order: 2, clear_color: ClearColorConfig::None, ..default() },
        Tonemapping::None,
        HudCam,
        RenderLayers::layer(2),
        Projection::Orthographic(OrthographicProjection { scaling_mode: ScalingMode::Fixed { width: 1.0, height: 0.875 }, near: -1000.0, far: 1000.0, ..OrthographicProjection::default_3d() }),
        Transform::IDENTITY.looking_to(Vec3::Z, Vec3::Y),
    ));
    if let Some(h) = &target {
        hc.insert(RenderTarget::Image(h.clone().into()));
    }
    if view.rt && cfg!(feature = "rt") {
        hc.insert(bevy::camera::Hdr);
    }
    #[cfg(feature = "solari")]
    if rtgi {
        hc.insert(scooby_recomp::engine::gfx::rtgi::companion());
    }
    // P26 R45: the display-space decode ends the frame on its own camera (order 3, draws nothing,
    // no viewport = the WHOLE target). It used to sit on the HUD camera, whose viewport is the
    // centred 4:3 rect, so in Hor+ the side strips kept raw display values (pale). In 4:3 the HUD
    // viewport is the whole target -> same pixels as before. The movie camera (order 10) stays after it.
    if scooby_recomp::engine::gfx::bevy_adapter::display_space() {
        let mut dc = commands.spawn((
            Camera3d::default(),
            Camera { order: 3, clear_color: ClearColorConfig::None, ..default() },
            Tonemapping::None,
            RenderLayers::layer(30),
            game_fx::DisplayDecode::default(),
        ));
        if let Some(h) = &target {
            dc.insert(RenderTarget::Image(h.clone().into()));
        }
        if view.rt && cfg!(feature = "rt") {
            dc.insert(bevy::camera::Hdr);
        }
        #[cfg(feature = "solari")]
        if rtgi {
            dc.insert(scooby_recomp::engine::gfx::rtgi::companion());
        }
    }
    // P26 R28: PS2 destination-alpha "stencil" (game_fx::StencilRead): the EnableStencilWrite objects
    // (owner logic flag 0x8000) are drawn again by this camera (same view as GameCam, layer
    // STENCIL_LAYER) into an alpha mask cleared to 0 every frame (EFGraphicsMgr_SP::ClearStencil)
    let mut mask = Image::new_target_texture(tw, th, TextureFormat::Rgba8Unorm, None);
    mask.texture_descriptor.usage |= TextureUsages::TEXTURE_BINDING;
    let mask = images.add(mask);
    commands.spawn((
        Camera3d::default(),
        Camera { order: -1, clear_color: ClearColorConfig::Custom(Color::NONE), ..default() },
        Tonemapping::None,
        Msaa::Off,
        StencilCam,
        RenderLayers::layer(STENCIL_LAYER),
        Projection::Perspective(PerspectiveProjection { fov: 60f32.to_radians(), near: 0.1, far: 2000.0, ..default() }),
        RenderTarget::Image(mask.clone().into()),
    ));
    commands.insert_resource(StencilMask(mask));
}

/// P33 R3: this frame draws occluded sprites (their sample squares need the MaskOccluder twins)
#[derive(Resource, Default)]
pub(crate) struct OccSpritesActive(pub(crate) bool);
/// P26 R28: render layer of the stencil-mask camera
pub(crate) const STENCIL_LAYER: usize = 29;
#[derive(Component)]
pub(crate) struct StencilCam;
/// P26 R28: the destination-alpha mask image (alpha >= 1.0 = frame alpha bit 7 set)
#[derive(Resource)]
pub(crate) struct StencilMask(pub(crate) Handle<Image>);
/// P26 R29: occluder twin of an opaque layer-0 entity on the stencil-mask camera (child, same mesh)
#[derive(Component)]
pub(crate) struct MaskTwin;
#[derive(Component)]
pub(crate) struct HasMaskTwin(pub(crate) Entity);
#[derive(Resource, Default)]
pub(crate) struct MaskOccluderMat(pub(crate) HashMap<AssetId<StandardMaterial>, Handle<game_fx::MaskOccluder>>);

/// P26 R29: the GS writes the destination alpha of an EnableStencilWrite object only where its pixels
/// pass the Z test, so world geometry in front of it keeps alpha 0 there. Every opaque entity of the
/// game camera (layer 0, not itself a stencil writer) gets a child twin on STENCIL_LAYER drawn with
/// game_fx::MaskOccluder (depth only, writes alpha 0); twins follow the parent's transform/visibility
/// and die with it. Stencil writers and non-opaque materials hide their twin; all twins hide while
/// the frame has no stencil writer.
pub(crate) fn stencil_occluders(world: &mut World) {
    if !stencil_on() {
        return;
    }
    if !world.contains_resource::<MaskOccluderMat>() {
        world.init_resource::<MaskOccluderMat>();
    }
    let stencil = RenderLayers::layer(STENCIL_LAYER);
    let rows: Vec<(Entity, Handle<Mesh>, AssetId<StandardMaterial>, bool, Option<Entity>)> = world
        .query_filtered::<(Entity, &Mesh3d, &MeshMaterial3d<StandardMaterial>, Option<&RenderLayers>, Option<&HasMaskTwin>), Without<MaskTwin>>()
        .iter(world)
        .filter(|(_, _, _, l, _)| l.is_none_or(|l| l.intersects(&RenderLayers::layer(0))))
        .map(|(e, m, mat, l, t)| (e, m.0.clone(), mat.0.id(), l.is_some_and(|l| l.intersects(&stencil)), t.map(|t| t.0)))
        .collect();
    // no stencil writer this frame: the mask stays clear, skip the occluder pass (twins hidden)
    // P33 R3: the occluded-sprite sample squares (game_fx::OccSquare) need the occluder world too
    let any_writer = rows.iter().any(|r| r.3) || world.get_resource::<OccSpritesActive>().is_some_and(|o| o.0);
    for (e, mesh, mat, is_writer, twin) in rows {
        let opaque = world.resource::<Assets<StandardMaterial>>().get(mat).is_some_and(|m| matches!(m.alpha_mode, AlphaMode::Opaque | AlphaMode::Mask(_)));
        let show = opaque && !is_writer && any_writer;
        match twin {
            Some(t) if world.get_entity(t).is_ok() => {
                let vis = if show { Visibility::Inherited } else { Visibility::Hidden };
                let same = world.get::<Mesh3d>(t).is_some_and(|m| m.0 == mesh);
                let mut tw = world.entity_mut(t);
                tw.insert(vis);
                if !same {
                    tw.insert(Mesh3d(mesh));
                }
            }
            _ if show => {
                let occ = match world.resource::<MaskOccluderMat>().0.get(&mat) {
                    Some(h) => h.clone(),
                    None => {
                        let Some(base) = world.resource::<Assets<StandardMaterial>>().get(mat).cloned() else { continue };
                        let h = world.resource_mut::<Assets<game_fx::MaskOccluder>>().add(game_fx::MaskOccluder { base, extension: game_fx::MaskOccluderExt {} });
                        world.resource_mut::<MaskOccluderMat>().0.insert(mat, h.clone());
                        h
                    }
                };
                let t = world.spawn((MaskTwin, Mesh3d(mesh), MeshMaterial3d(occ), Transform::IDENTITY, Visibility::Inherited, stencil.clone(), ChildOf(e))).id();
                world.entity_mut(e).insert(HasMaskTwin(t));
            }
            _ => {}
        }
    }
}

/// P40 R3 (B#9): particle batches with GS ALPHA 0xa1 (type flag 0x80) draw with game_fx::GsSubtractMaterial
/// (Cd - Cs, ReverseSubtract). ApplyParticles re-inserts the StandardMaterial every frame (as for
/// stencil_particles), so the swap runs every frame; a slot whose batch is no longer 0xa1 drops it.
#[derive(Resource, Default)]
pub(crate) struct SubParticleMats(pub(crate) HashMap<AssetId<StandardMaterial>, Handle<game_fx::GsSubtractMaterial>>);
pub(crate) fn sub_particles(world: &mut World, ps: &[scooby_recomp::engine::particle::PLDrawBatch], bs: &[scooby_recomp::engine::particle::PLDrawBatch]) {
    if !scooby_recomp::engine::gfx::bevy_adapter::sub_blend_hw() {
        return;
    }
    if !world.contains_resource::<SubParticleMats>() {
        world.init_resource::<SubParticleMats>();
    }
    let rows: Vec<(Entity, bool, Option<Handle<StandardMaterial>>)> = world
        .query::<(Entity, &scooby_recomp::engine::gfx::bevy_adapter::ParticleBatchEntity, Option<&MeshMaterial3d<StandardMaterial>>)>()
        .iter(world)
        .map(|(e, id, m)| {
            let b = if id.billboard { bs.get(id.index) } else { ps.get(id.index) };
            (e, b.is_some_and(|b| b.blend & 0xff == 0xa1), m.map(|m| m.0.clone()))
        })
        .collect();
    for (e, sub, sm) in rows {
        match (sub, sm) {
            (true, Some(sm)) => {
                let h = match world.resource::<SubParticleMats>().0.get(&sm.id()) {
                    Some(h) => h.clone(),
                    None => {
                        let Some(base) = world.resource::<Assets<StandardMaterial>>().get(&sm).cloned() else { continue };
                        let h = world.resource_mut::<Assets<game_fx::GsSubtractMaterial>>().add(game_fx::GsSubtractMaterial { base, extension: game_fx::GsSubtract {} });
                        world.resource_mut::<SubParticleMats>().0.insert(sm.id(), h.clone());
                        h
                    }
                };
                world.entity_mut(e).remove::<MeshMaterial3d<StandardMaterial>>().insert(MeshMaterial3d(h));
            }
            (false, Some(_)) => {
                world.entity_mut(e).remove::<MeshMaterial3d<game_fx::GsSubtractMaterial>>();
            }
            _ => {}
        }
    }
}

/// P26 R29: PLEmitter::BeginRender brackets particle types with flag 0x100 with EnableStencilRead(1/0)
/// (PLEmitter.cpp:70/84): those batches get the stencil-read material like the sprite groups.
#[derive(Resource, Default)]
pub(crate) struct StencilParticleMats(pub(crate) HashMap<AssetId<StandardMaterial>, Handle<game_fx::StencilReadMaterial>>);
pub(crate) fn stencil_particles(world: &mut World, ps: &[scooby_recomp::engine::particle::PLDrawBatch], bs: &[scooby_recomp::engine::particle::PLDrawBatch]) {
    if !world.contains_resource::<StencilParticleMats>() {
        world.init_resource::<StencilParticleMats>();
    }
    let mask = world.get_resource::<StencilMask>().map(|m| m.0.clone());
    let rows: Vec<(Entity, bool, Option<Handle<StandardMaterial>>)> = world
        .query::<(Entity, &scooby_recomp::engine::gfx::bevy_adapter::ParticleBatchEntity, Option<&MeshMaterial3d<StandardMaterial>>)>()
        .iter(world)
        .map(|(e, id, m)| {
            let b = if id.billboard { bs.get(id.index) } else { ps.get(id.index) };
            (e, b.is_some_and(|b| b.stencil_read) && stencil_on(), m.map(|m| m.0.clone()))
        })
        .collect();
    for (e, read, sm) in rows {
        match (read, sm, &mask) {
            (true, Some(sm), Some(mask)) => {
                let h = match world.resource::<StencilParticleMats>().0.get(&sm.id()) {
                    Some(h) => h.clone(),
                    None => {
                        let Some(base) = world.resource::<Assets<StandardMaterial>>().get(&sm).cloned() else { continue };
                        let h = world.resource_mut::<Assets<game_fx::StencilReadMaterial>>().add(game_fx::StencilReadMaterial { base, extension: game_fx::StencilRead { mask: mask.clone() } });
                        world.resource_mut::<StencilParticleMats>().0.insert(sm.id(), h.clone());
                        h
                    }
                };
                world.entity_mut(e).remove::<MeshMaterial3d<StandardMaterial>>().insert(MeshMaterial3d(h));
            }
            (false, Some(_), _) => {
                world.entity_mut(e).remove::<MeshMaterial3d<game_fx::StencilReadMaterial>>();
            }
            _ => {}
        }
    }
}

/// P26 R31: EFTextureAnimNode::ApplyText/RestoreText (RpMaterialSetTexture on the material Connect
/// found). deviation: the material is found by texture name at draw time (every material of the clump
/// using the node's original texture, not only the first one per atomic/LOD); same result for the
/// shipped data (one animated material per clump).
pub(crate) struct TexAnimSwap {
    /// (original texture, current frame texture)
    pub(crate) list: Vec<(String, String)>,
    /// swapped (geometry, material, original name)
    pub(crate) saved: Vec<(usize, usize, String)>,
}
impl scooby_recomp::engine::gfx::render::TexAnimSeam for TexAnimSwap {
    fn ApplyText(&mut self, clump: &mut scooby_recomp::engine::rw::clump::RpClump, _lod: u32) {
        if self.list.is_empty() {
            return;
        }
        for (gi, g) in clump.geometries.iter_mut().enumerate() {
            for (mi, m) in g.materials.iter_mut().enumerate() {
                let Some(t) = m.texture.as_mut() else { continue };
                if let Some((_, cur)) = self.list.iter().find(|(o, _)| o.eq_ignore_ascii_case(&t.name)) {
                    self.saved.push((gi, mi, std::mem::replace(&mut t.name, cur.clone())));
                }
            }
        }
    }
    fn RestoreText(&mut self, clump: &mut scooby_recomp::engine::rw::clump::RpClump, _lod: u32) {
        for (gi, mi, n) in self.saved.drain(..) {
            if let Some(t) = clump.geometries[gi].materials[mi].texture.as_mut() {
                t.name = n;
            }
        }
    }
}

/// `GAME_STENCIL=0`: old behaviour (stencil-read sprites drawn everywhere; comparison only)
pub(crate) fn stencil_on() -> bool {
    !std::env::var("GAME_STENCIL").is_ok_and(|v| v == "0")
}

/// P26 R28: the mask camera follows GameCam (view, projection, target size)
pub(crate) fn sync_stencil_cam(world: &mut World) {
    let Some((t, p, size)) = world
        .query_filtered::<(&Transform, &Projection, &Camera), With<GameCam>>()
        .iter(world)
        .next()
        .map(|(t, p, c)| (*t, p.clone(), c.physical_viewport_size()))
    else {
        return;
    };
    if let Some((mut st, mut sp)) = world.query_filtered::<(&mut Transform, &mut Projection), With<StencilCam>>().iter_mut(world).next() {
        *st = t;
        *sp = p;
    }
    let (Some(size), Some(h)) = (size, world.get_resource::<StencilMask>().map(|m| m.0.clone())) else { return };
    let mut images = world.resource_mut::<Assets<Image>>();
    if images.get(&h).is_some_and(|i| i.size() != size) {
        if let Some(mut i) = images.get_mut(&h) {
            i.resize(bevy::render::render_resource::Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 });
        }
    }
}
