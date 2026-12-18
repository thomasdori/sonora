use std::collections::HashSet;

use ui::{
    ActiveTheme as _, Button, DraggedPin, Label, Panel, Pin, PinKind, Popup, SNUG, Scroller,
    Shield, Side, drop_into as drop_into_bounds,
};

use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, DragMoveEvent, Entity, FontWeight, MouseButton, MouseDownEvent,
    Pixels, Point, Render, ScrollHandle, SharedString,
};
use gpui::{Window, div, px};
use music::{ItemId, Shape};
use router::{Destination, LibraryTab, Navigation, NavigationEvent, navigate};
use state::{
    Addition, AppSettings, Filed, Folder, Leaving, Library, Pins, Playback, Shelf, Slot, Sonora,
    Variant,
};

use crate::chrome::panels;
use crate::shared::menus::{ItemMenu, item_menu};
use crate::shared::nav::nav_icon;
use crate::shared::playlist_editor::{Edit, PlaylistEditor};

const MIN_WIDTH: Pixels = px(160.);
const MAX_WIDTH: Pixels = px(400.);
/// The rail's side padding in rem.
const RAIL_INSET: f32 = 0.5;
const BORDER: Pixels = px(1.);
/// How far the scrollbar's thumb stands in from the sidebar's edge, which sets it about midway
/// between the rows and the sheet's edge.
const BAR_INSET: Pixels = px(2.);
/// The side padding of a navigation row, which the library heading lines up with. It matches
/// the regular `ui::Button`.
const ROW_INSET: Pixels = px(12.);

/// One playlist or folder in the sidebar's nested playlist list.
enum SidebarPlaylistEntry {
    Playlist {
        id: ItemId,
        name: String,
        pin: Option<Pin>,
    },
    Folder {
        id: ItemId,
        name: String,
        entries: Vec<Self>,
    },
}

pub(crate) struct SidebarLeft {
    settings: Entity<AppSettings>,
    trail: Entity<Navigation>,
    width: Pixels,
    open: bool,
    /// Whether the listener folded the sidebar down to the rail.
    rail: bool,
    /// Whether the bars are being arranged, which opens the sidebar so items can go into it.
    arranging: bool,
    rail_width: Pixels,
    /// Whether the window leaves too little room for the full width, so only the rail fits.
    narrow: bool,
    cramped: bool,
    forced: Option<bool>,
    resize: super::SidebarResize,
    playlists_open: bool,
    folders_open: HashSet<ItemId>,
    pins: Entity<Pins>,
    library: Entity<Library>,
    playback: Entity<Playback>,
    drop_into: Option<Pin>,
    track_menu: ItemMenu,
    context_menu: Option<(Pin, Point<Pixels>)>,
    scrollbar: Entity<ui::Scrollbar>,
}

impl SidebarLeft {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let settings = Sonora::global(cx).settings.clone();
        let pins = Sonora::global(cx).pins.clone();
        let library = Sonora::global(cx).library.clone();
        let playback = Sonora::global(cx).playback.clone();
        cx.observe(&library, |_, _, cx| cx.notify()).detach();
        cx.observe(&pins, |_, _, cx| cx.notify()).detach();
        cx.observe(&playback, |_, _, cx| cx.notify()).detach();
        let stations = Sonora::global(cx).radio_stations.clone();
        cx.observe(&stations, |_, _, cx| cx.notify()).detach();
        let session = Sonora::global(cx).session.clone();
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        // a Comments item placed here shows while a song can carry them
        let comments = Sonora::global(cx).comments.clone();
        cx.observe(&comments, |_, _, cx| cx.notify()).detach();
        let chrome = super::Chrome::entity(cx);
        cx.observe(&chrome, |_, _, cx| cx.notify()).detach();
        let me = cx.entity_id();
        let playlist_scrollbar = cx.new(|_| ui::Scrollbar::inset().watching(me));
        let scrollbar = cx.new(|_| {
            ui::Scrollbar::new(ScrollHandle::new())
                .passive()
                .edge_inset(BAR_INSET)
                .watching(me)
        });
        let width = sidebar_width(settings.read(cx));
        let open = settings.read(cx).sidebar_open();
        let rail = settings.read(cx).sidebar_rail();
        let trail = router::trail(cx);

        cx.observe(&settings, |_, _, cx| cx.notify()).detach();
        cx.observe(&trail, |this, _, cx| {
            this.arranging = panels::arranging(cx);
            cx.notify();
        })
        .detach();
        cx.subscribe(&trail, |this, _, _: &NavigationEvent, cx| {
            this.dismiss(cx);
            cx.notify();
        })
        .detach();

        Self {
            settings,
            trail,
            width,
            open,
            rail,
            arranging: panels::arranging(cx),
            rail_width: Pixels::ZERO,
            narrow: false,
            forced: None,
            cramped: false,
            resize: Default::default(),
            playlists_open: false,
            folders_open: HashSet::new(),
            pins,
            library,
            playback,
            drop_into: None,
            track_menu: ItemMenu::new(playlist_scrollbar, cx),
            context_menu: None,
            scrollbar,
        }
    }

    fn dismiss_menu(&mut self, cx: &mut Context<Self>) {
        self.track_menu.reset(cx);
        self.context_menu = None;
        cx.notify();
    }

    fn menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (pin, position) = self.context_menu.clone()?;
        let menu = item_menu(&pin, &self.track_menu, self.playback.clone(), cx);
        Some(
            Popup::new(position, menu)
                .on_close(cx.listener(|this, _, _, cx| this.dismiss_menu(cx))),
        )
    }

    pub fn is_open(&self) -> bool {
        self.forced
            .unwrap_or((self.open || self.arranging) && !self.cramped)
    }

    pub fn overlays(&self) -> bool {
        self.cramped && (self.is_open() || self.resize.shown > Pixels::ZERO)
    }

    /// Whether the window has folded a full sidebar onto the rail by itself. An overlaid one
    /// floats over the content, so it keeps the listener's own width.
    fn squeezed(&self) -> bool {
        self.narrow && !self.cramped
    }

    /// Whether the sidebar is drawn as the rail, which it is whenever its current width is
    /// below halfway between the rail and the minimum, partway through a slide or drag too.
    fn folded(&self) -> bool {
        self.breadth() < (self.rail_width + MIN_WIDTH) / 2.
    }

    /// Takes the width the workspace shows this frame, so the sidebar keeps drawing until a
    /// slide or drag is over.
    pub(crate) fn present(&mut self, shown: Pixels, target: Pixels, cx: &mut Context<Self>) {
        if self.resize.present(shown, target, self.rail_width) {
            cx.notify();
        }
    }

    pub fn slides(&self) -> usize {
        self.resize.slides
    }

    /// How wide the sidebar is when it shows, whether or not it shows now.
    pub fn breadth(&self) -> Pixels {
        self.resize.panel.unwrap_or_else(|| self.rest_width())
    }

    /// The width the sidebar settles at once no drag or slide moves it.
    fn rest_width(&self) -> Pixels {
        match self.rail || self.squeezed() {
            true => self.rail_width,
            false => self.width,
        }
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if !(self.cramped && self.is_open()) {
            return;
        }
        self.resize.slides += 1;
        self.forced = Some(false);
        cx.notify();
    }

    pub fn occupied_width(&self) -> Pixels {
        match self.is_open() {
            true => self.resize.drag.unwrap_or_else(|| self.rest_width()),
            false => Pixels::ZERO,
        }
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        // Arranging panels holds a full sidebar open, so a toggle there would only flip the saved
        // state and hide it once the user is done.
        if self.arranging && !self.cramped {
            return;
        }
        self.resize.slides += 1;
        match self.cramped {
            true => self.forced = Some(!self.is_open()),
            false => {
                self.open = !self.open;
                self.persist(cx);
            }
        }
        cx.notify();
    }

    fn ceiling(&self, window: &Window, cx: &Context<Self>) -> Pixels {
        let reserved = match self.overlays() {
            true => Pixels::ZERO,
            // Held to the room that keeps it unfolded, so a drag never widens it onto the rail.
            false => SNUG + super::Chrome::reserved_right(cx),
        };

        super::cap(MIN_WIDTH, MAX_WIDTH, reserved, window)
    }

    /// Steps the sidebar down as the window narrows, from the room left once `right` pixels
    /// are held back for the right sidebar: a full sidebar folds onto the rail once it would
    /// leave the content less than `SNUG`, and either one goes cramped when even the rail
    /// leaves less than that. This runs inside a render, where a notify schedules nothing,
    /// so a flip asks for a full window refresh too. That effect lands once the draw is over.
    pub fn adapt(&mut self, right: Pixels, window: &Window, cx: &mut Context<Self>) {
        self.width = ui::snapped(self.width, window);
        self.rail_width = rail_width(window, cx);

        let room = window.viewport_size().width - right;
        let narrow = room - self.width < SNUG;
        let cramped = room - self.rail_width < SNUG;
        if narrow == self.narrow && cramped == self.cramped {
            return;
        }
        if cramped != self.cramped {
            self.forced = None;
        }
        self.narrow = narrow;
        self.cramped = cramped;
        cx.notify();
        cx.refresh_windows();
    }

    /// Ends an edge drag. One let go of at zero closes the sidebar and keeps the saved width and
    /// fold, so the toggle reopens it as it was. Runs inside a render, so it asks for a window
    /// refresh for the title bar's toggle to follow.
    pub(crate) fn settle(&mut self, cx: &mut Context<Self>) {
        let Some(width) = self.resize.drag.take() else {
            return;
        };
        if width == Pixels::ZERO {
            match self.cramped {
                true => self.forced = Some(false),
                false => self.open = false,
            }
        } else if !self.squeezed() {
            self.rail = width == self.rail_width;
            if !self.rail {
                self.width = width;
            }
        }
        self.persist(cx);
        cx.notify();
        cx.refresh_windows();
    }

    /// The sidebar's two slots of navigation rows, on the rail and in the full sidebar alike: the
    /// rows on top, then the library's under a heading, or a rule on the rail. While the bars are
    /// arranged both slots show as tiles, empty or not.
    fn navigation(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let folded = self.folded();
        let variant = match folded {
            true => Variant::Compact,
            false => Variant::Full,
        };
        let mut rows = Vec::new();
        if panels::tiled(cx) {
            for slot in [Slot::Sidebar, Slot::Library] {
                if slot == Slot::Library {
                    rows.push(match folded {
                        true => self.divider(cx),
                        false => self.section("sidebar-library", cx),
                    });
                }
                let tiles = panels::tiles(slot, variant, window, cx);
                let base = div().id(SharedString::from(format!("sidebar-{}", slot.id())));
                rows.push(
                    panels::frame(slot, base, window, cx)
                        .children(tiles)
                        .into_any_element(),
                );
            }
            return rows;
        }
        let top = self.navigation_slot(Slot::Sidebar, variant, window, cx);
        let library = self.navigation_slot(Slot::Library, variant, window, cx);
        let (some_top, some_library) = (!top.is_empty(), !library.is_empty());
        rows.extend(top);
        match folded {
            true if some_top && some_library => rows.push(self.divider(cx)),
            true => {}
            false if some_library => rows.push(self.section("sidebar-library", cx)),
            false => {}
        }
        rows.extend(library);
        rows
    }

    /// Draws one sidebar slot, expanding Playlists when the full library slot is shown.
    fn navigation_slot(
        &self,
        slot: Slot,
        variant: Variant,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let drawn = panels::items(slot, cx)
            .into_iter()
            .map(|item| {
                let element = match (slot, item, variant) {
                    (Slot::Library, state::Item::Playlists, Variant::Full) => {
                        Some(self.playlists_item(cx))
                    }
                    _ => panels::control(item, slot, variant, window, cx),
                };
                (item, element)
            })
            .collect();
        panels::lay_out(slot, drawn, cx)
    }

    /// Draws the Playlists navigation row and, when expanded, its playlist-name links.
    fn playlists_item(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let open = self.playlists_open;
        let destination = Destination::Library(LibraryTab::Playlists);
        let active = destination.same_section(&self.trail.read(cx).current());
        let entries = match open {
            true => {
                let pins = self.pins.read(cx).entries(cx);
                let mut pinned_ids = HashSet::new();
                let mut pinned_playlists = Vec::new();
                for pin in pins.iter().filter(|pin| pin.kind == PinKind::Playlist) {
                    let id = state::pinned_item(pin);
                    pinned_ids.insert(id.clone());
                    pinned_playlists.push((
                        Shelf::of(&id),
                        SidebarPlaylistEntry::Playlist {
                            id,
                            name: pin.title.clone(),
                            pin: Some(pin.clone()),
                        },
                    ));
                }

                let library = self.library.read(cx);
                let mut folders = Vec::new();
                let mut playlists = Vec::new();
                for shelf in [Shelf::Streaming, Shelf::Local] {
                    let (shelf_folders, shelf_playlists) =
                        sidebar_playlists(&library, shelf, &pinned_ids);
                    folders.extend(shelf_folders.into_iter().map(|entry| (shelf, entry)));
                    playlists.extend(shelf_playlists.into_iter().map(|entry| (shelf, entry)));
                }
                pinned_playlists.extend(folders);
                pinned_playlists.extend(playlists);
                pinned_playlists
            }
            false => Vec::new(),
        };

        let row = div()
            .flex()
            .items_center()
            .w_full()
            .child(
                crate::shared::nav::nav_row(
                    "sidebar-playlists-link",
                    "nav-playlists",
                    theme.muted_foreground,
                    theme.sidebar_accent,
                )
                .icon(LibraryTab::Playlists.icon())
                .flex_1()
                .lit(active, theme.sidebar_accent)
                .tint(match active {
                    true => theme.foreground,
                    false => theme.muted_foreground,
                })
                .when(active, |button| button.aria_selected(true))
                .on_click(move |_, _, cx| navigate(destination.clone(), cx)),
            )
            .child(
                nav_icon(
                    "sidebar-playlists-toggle",
                    "sidebar-playlists-toggle",
                    chevron(open),
                    theme.muted_foreground,
                    theme.sidebar_accent,
                )
                .expanded(open)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.playlists_open = !this.playlists_open;
                    cx.notify();
                })),
            );

        div()
            .id("sidebar-playlists")
            .flex()
            .flex_col()
            .w_full()
            .child(row)
            .when(open, |item| {
                let count = entries.len();
                item.child(
                    div()
                        .id("sidebar-playlist-entries")
                        .role(Role::List)
                        .flex()
                        .flex_col()
                        .gap_1()
                        .pl(theme.metrics.control_small)
                        .children(entries.iter().enumerate().map(|(index, (shelf, entry))| {
                            self.playlist_entry(*shelf, entry, index, count, cx)
                        })),
                )
            })
            .into_any_element()
    }

    /// Draws a playlist or folder and the open folder's nested entries.
    fn playlist_entry(
        &self,
        shelf: Shelf,
        entry: &SidebarPlaylistEntry,
        index: usize,
        count: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        match entry {
            SidebarPlaylistEntry::Playlist { id, name, pin } => {
                let destination = Destination::Playlist(id.text().into());
                let key = sidebar_entry_key("playlist", shelf, id);
                let target = Pin::new(PinKind::Playlist, id.to_string(), name.clone());
                let aimed = self.drop_into.as_ref() == Some(&target);
                let row = div()
                    .id(key.clone())
                    .role(Role::ListItem)
                    .aria_position_in_set(index + 1)
                    .aria_size_of_set(count)
                    .w_full()
                    .child(
                        Button::new(key)
                            .ghost()
                            .label(name.clone())
                            .tint(theme.muted_foreground)
                            .gap_2p5()
                            .justify_start()
                            .lit(aimed, theme.sidebar_accent)
                            .active(move |style| style.bg(theme.sidebar_accent))
                            .w_full()
                            .on_click(move |_, _, cx| navigate(destination.clone(), cx)),
                    )
                    .when_some(pin.clone(), |row, pin| {
                        row.on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                this.track_menu.reset(cx);
                                this.context_menu = Some((pin.clone(), event.position));
                                cx.notify();
                            }),
                        )
                    })
                    .on_drag_move(cx.listener({
                        let target = target.clone();
                        move |this, event: &DragMoveEvent<DraggedPin>, _, cx| {
                            let dragged = event.drag(cx);
                            let into = (drop_into_bounds(event.bounds, event.event.position)
                                && this.accepts(dragged, &target, cx))
                            .then(|| target.clone());
                            if this.drop_into != into {
                                this.drop_into = into;
                                cx.notify();
                            }
                        }
                    }))
                    .on_drop(cx.listener(move |this, dragged: &DraggedPin, window, cx| {
                        this.drop_into = None;
                        if !this.accepts(dragged, &target, cx) {
                            return;
                        }
                        match dragged.is_group() {
                            true => this.add_all_into(&target, &dragged.pins(), cx),
                            false => this.add_into(&target, &dragged.pin, window, cx),
                        }
                    }));
                row.into_any_element()
            }
            SidebarPlaylistEntry::Folder { id, name, entries } => {
                let open = self.folders_open.contains(id);
                let folder_id = id.clone();
                let destination = Destination::Folder(id.text().into());
                let key = sidebar_entry_key("folder", shelf, id);
                let link = sidebar_entry_key("folder-link", shelf, id);
                let toggle = sidebar_entry_key("folder-toggle", shelf, id);
                div()
                    .id(key.clone())
                    .role(Role::ListItem)
                    .aria_position_in_set(index + 1)
                    .aria_size_of_set(count)
                    .flex()
                    .flex_col()
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .w_full()
                            .child(
                                Button::new(link)
                                    .ghost()
                                    .icon(PinKind::Folder.icon())
                                    .label(name.clone())
                                    .tint(theme.muted_foreground)
                                    .gap_2p5()
                                    .justify_start()
                                    .lit(false, theme.sidebar_accent)
                                    .active(move |style| style.bg(theme.sidebar_accent))
                                    .flex_1()
                                    .on_click(move |_, _, cx| navigate(destination.clone(), cx)),
                            )
                            .child(
                                nav_icon(
                                    toggle,
                                    "sidebar-folder-toggle",
                                    chevron(open),
                                    theme.muted_foreground,
                                    theme.sidebar_accent,
                                )
                                .expanded(open)
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if !this.folders_open.remove(&folder_id) {
                                            this.folders_open.insert(folder_id.clone());
                                        }
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .when(open, |folder| {
                        folder.child(
                            div()
                                .id(sidebar_entry_key("folder-entries", shelf, id))
                                .role(Role::List)
                                .flex()
                                .flex_col()
                                .gap_1()
                                .pl(theme.metrics.control_small)
                                .children(entries.iter().enumerate().map(|(index, entry)| {
                                    self.playlist_entry(shelf, entry, index, entries.len(), cx)
                                })),
                        )
                    })
                    .into_any_element()
            }
        }
    }

    /// Whether a dragged selection contains only songs from the target playlist's shelf.
    fn accepts(&self, dragged: &DraggedPin, target: &Pin, cx: &App) -> bool {
        let playlist = state::pinned_item(target);
        let shelf = Shelf::of(&playlist);
        target.kind == PinKind::Playlist
            && dragged.pins().iter().all(|song| {
                song.kind == PinKind::Song && Shelf::of_track(&state::pinned_track(song)) == shelf
            })
            && self.library.read(cx).is_editable(&playlist)
    }

    /// Adds a selection to a playlist in order, leaving out known tracks and repeats.
    fn add_all_into(&self, target: &Pin, songs: &[Pin], cx: &mut Context<Self>) {
        let playlist = state::pinned_item(target);
        let library = self.library.read(cx);
        let mut seen = HashSet::new();
        let tracks = songs
            .iter()
            .map(state::pinned_track)
            .filter(|track| {
                library.holds(&playlist, track) != Some(true) && seen.insert(track.clone())
            })
            .collect();
        self.library.update(cx, |library, cx| {
            library.add_tracks_to_playlist(playlist, Addition::Tracks(tracks), cx)
        });
    }

    /// Adds one song, asking before a duplicate and moving it when Shift is held.
    fn add_into(&self, target: &Pin, song: &Pin, window: &mut Window, cx: &mut Context<Self>) {
        let library = self.library.read(cx);
        let Some(playlist) = library.playlist(&state::pinned_item(target)).cloned() else {
            return;
        };
        let track = state::pinned_track(song);
        let leaving = window
            .modifiers()
            .shift
            .then(|| self.leaves(song, &playlist.id, cx))
            .flatten();
        match library.holds(&playlist.id, &track) == Some(true) {
            true => PlaylistEditor::open(
                Edit::Again {
                    playlist,
                    track,
                    leaving,
                },
                window,
                cx,
            ),
            false => self.library.update(cx, |library, cx| match leaving {
                Some(leaving) => library.move_to_playlist(playlist.id, track, leaving, cx),
                None => library.add_to_playlist(playlist.id, track, cx),
            }),
        }
    }

    /// What a moved song leaves, if its source is editable.
    fn leaves(&self, song: &Pin, target: &ItemId, cx: &App) -> Option<Leaving> {
        let library = self.library.read(cx);
        match crate::shared::pins::leaving(song.origin.as_ref()?)? {
            Leaving::Liked => {
                (library.shape(Shelf::Streaming) == Shape::Saved).then_some(Leaving::Liked)
            }
            Leaving::Playlist(id) => {
                (id != *target && library.is_editable(&id)).then_some(Leaving::Playlist(id))
            }
        }
    }

    /// A heading over a group of entries, set like a settings group's heading. It starts where
    /// the glyphs of the rows below it start.
    fn section(&self, key: &'static str, cx: &App) -> AnyElement {
        let theme = cx.theme();

        div()
            .flex()
            .flex_none()
            .items_center()
            .h(theme.metrics.control_small)
            .pl(ROW_INSET)
            .mt(theme.metrics.pad)
            .child(
                Label::new(i18n::lookup(key, None))
                    .eyebrow()
                    .font_weight(FontWeight::MEDIUM),
            )
            .into_any_element()
    }

    /// A rule between two groups on the rail, where there is no room for a heading.
    fn divider(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();

        div()
            .h(BORDER)
            .mx_2()
            .my_1()
            .bg(theme.sidebar_border)
            .into_any_element()
    }

    fn persist(&self, cx: &mut Context<Self>) {
        let width = self.width / px(1.);
        let open = self.open;
        let rail = self.rail;
        self.settings.update(cx, |settings, cx| {
            settings.set_sidebar(width, open, rail, cx)
        });
    }
}

impl Render for SidebarLeft {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let sidebar_bg = theme.sidebar;
        let sidebar_border = theme.sidebar_border;
        let foot = super::foot_radius(window, cx);

        self.adapt(super::Chrome::reserved_right(cx), window, cx);
        if !cx.has_active_drag() {
            self.drop_into = None;
        }

        panels::animate(window, cx);
        let rows = self.navigation(window, cx);

        let overlaid = self.overlays();
        let rail = self.folded();
        let bottom = super::Chrome::bottom(cx);
        let perch = ui::return_top("sidebar-return-top", &self.scrollbar, cx);
        // Fade through the layout change using the spring's actual width, so reversing
        // the grip reverses the fade too.
        let fold = ((MIN_WIDTH - self.breadth()) / (MIN_WIDTH - self.rail_width)).clamp(0., 1.);
        let opacity = 0.25 + 0.75 * (1. - 2. * fold).abs();
        // The rail is too narrow to give the bar a strip of its own, so there it only marks
        // where the rows are while they scroll.
        self.scrollbar
            .update(cx, |scrollbar, cx| scrollbar.set_passive(rail, cx));
        // The edge drags past the rail to zero, so a drag can close the sidebar.
        let panel = Panel::new("sidebar-left", Side::Left, self.breadth())
            .limits(Pixels::ZERO, MAX_WIDTH)
            .reach(self.ceiling(window, cx))
            .grip_above(bottom)
            .clears_scrollbar(!rail)
            .on_resize(cx.listener(|this, width: &Pixels, _, cx| {
                let width = match this.squeezed() {
                    true => (*width).min(this.rail_width),
                    false => *width,
                };
                // Arranging the bars holds a full sidebar open, so a drag stops at the rail.
                let width = match this.arranging && !this.cramped {
                    true => width.max(this.rail_width),
                    false => width,
                };
                this.resize
                    .drag_to(width, this.rest_width(), this.rail_width, MIN_WIDTH);
                cx.notify();
            }))
            .when(
                !self.is_open() && self.resize.shown == Pixels::ZERO,
                |this| this.hidden(),
            )
            .bg(sidebar_bg)
            .rounded_bl(foot)
            // Beside the page the sheet's own edge parts them. An overlaid sidebar floats over
            // the page and keeps its own.
            .border_color(match overlaid {
                true => sidebar_border,
                false => gpui::transparent_black(),
            })
            .when(overlaid, |this| {
                this.occlude()
                    .absolute()
                    .left(self.resize.shown - self.breadth())
                    .top_0()
                    .bottom_0()
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        Scroller::new("sidebar-left-rows", &self.scrollbar)
                            .bottom_inset(bottom)
                            // The rows start right under the title bar, so they fade out there
                            // as they scroll away instead of being cut off at its edge.
                            .fade_scrolled(theme.metrics.inset)
                            // Above an opaque player bar they end at its edge, so they fade out
                            // there too. A translucent one lets them pass under it instead.
                            .fade_remaining(match bottom > Pixels::ZERO {
                                true => Pixels::ZERO,
                                false => theme.metrics.inset,
                            })
                            // Under a floating island the page fades out at its foot, and the
                            // rows beside it fade there the way they do at the top.
                            .when(super::PlayerBar::floating(window, cx), |this| {
                                this.fade_bottom(theme.metrics.inset)
                            })
                            .size_full()
                            .child(
                                div()
                                    .id("sidebar-navigation")
                                    .role(Role::Navigation)
                                    .flex()
                                    .flex_col()
                                    .gap(panels::spacing(window))
                                    .w_full()
                                    // The first row keeps a little clear of the title bar.
                                    .pt(theme.metrics.pad)
                                    .pb_3()
                                    .map(|column| match rail {
                                        true => column.px(window.rem_size() * RAIL_INSET
                                            + (self.breadth() - self.rail_width) / 2.),
                                        false => column.px_3(),
                                    })
                                    // Leave the last row somewhere to go, clear of the
                                    // button that floats over the bottom.
                                    .pb(ui::perch_room(cx))
                                    .when(opacity < 1., |column| column.opacity(opacity))
                                    .children(rows),
                            ),
                    )
                    .children(perch.map(|perch| super::Chrome::sidebar_perch(perch, cx))),
            )
            .children(self.menu(cx));

        match overlaid {
            false => panel.into_any_element(),
            true => div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom_0()
                .child(
                    Shield::new("sidebar-shield")
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _: &MouseDownEvent, _, cx| this.dismiss(cx)),
                        ),
                )
                .child(panel)
                .into_any_element(),
        }
    }
}

/// How wide the left sidebar stands from its saved width, which the settings rail matches.
pub(crate) fn sidebar_width(settings: &AppSettings) -> Pixels {
    px(settings.sidebar_width()).clamp(MIN_WIDTH, MAX_WIDTH)
}

/// One pin's glance plus the rail's padding and border.
fn rail_width(window: &Window, cx: &App) -> Pixels {
    let glance = ui::Card::glance_size(window, cx);
    ui::snapped(
        glance + window.rem_size() * (RAIL_INSET * 2.) + BORDER,
        window,
    )
}

/// Builds the shelf's top-level folders and unpinned playlists.
fn sidebar_playlists(
    library: &Library,
    shelf: Shelf,
    pinned: &HashSet<ItemId>,
) -> (Vec<SidebarPlaylistEntry>, Vec<SidebarPlaylistEntry>) {
    let outline = library.outline(shelf);
    let folders = outline
        .top()
        .iter()
        .filter_map(|id| outline.folder(id))
        .map(|folder| sidebar_folder(library, shelf, folder, pinned))
        .collect();
    let playlists = library
        .state(shelf)
        .playlists()
        .iter()
        .filter(|playlist| !outline.is_filed(&playlist.id) && !pinned.contains(&playlist.id))
        .map(|playlist| SidebarPlaylistEntry::Playlist {
            id: playlist.id.clone(),
            name: playlist.name.clone(),
            pin: None,
        })
        .collect();
    (folders, playlists)
}

/// Builds a folder and the entries it directly contains, preserving provider order.
fn sidebar_folder(
    library: &Library,
    shelf: Shelf,
    folder: &Folder,
    pinned: &HashSet<ItemId>,
) -> SidebarPlaylistEntry {
    let outline = library.outline(shelf);
    let entries = folder
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Filed::Playlist(id) if !pinned.contains(id) => {
                library
                    .playlist(id)
                    .map(|playlist| SidebarPlaylistEntry::Playlist {
                        id: playlist.id.clone(),
                        name: playlist.name.clone(),
                        pin: None,
                    })
            }
            Filed::Playlist(_) => None,
            Filed::Folder(id) => outline
                .folder(id)
                .map(|folder| sidebar_folder(library, shelf, folder, pinned)),
        })
        .collect();
    SidebarPlaylistEntry::Folder {
        id: folder.id.clone(),
        name: folder.name.clone(),
        entries,
    }
}

/// Makes a stable row key from the shelf and the typed item id.
fn sidebar_entry_key(kind: &str, shelf: Shelf, id: &ItemId) -> SharedString {
    let shelf = match shelf {
        Shelf::Streaming => "streaming",
        Shelf::Local => "local",
    };
    SharedString::from(format!("sidebar-{shelf}-{kind}-{}", id.text()))
}

fn chevron(open: bool) -> &'static str {
    match open {
        true => "icons/chevron-down.svg",
        false => "icons/chevron-right.svg",
    }
}
