//! Janela principal: árvore de pastas e requests, seletor de ambiente e a
//! request aberta. Tudo é salvo sozinho no workspace em disco.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use caffeine_core::{
    Auth, Body, Environment, Folder, Id, KeyValue, Method, Protocol, Request, Variable,
    descendant_folders, inherited_auth, scope_for,
};
use caffeine_store::{LocalState, NewEntry, Store, VaultKind, WorkspaceData};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme, Icon, IconName, IndexPath, Sizable, StyledExt, WindowExt};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::env_editor::{EnvEditor, EnvironmentsChanged};
use crate::folder_view::{FolderChanged, FolderView};
use crate::import_panel::{ImportPanel, ImportRequested};
use crate::request_view::{
    CurlPasted, HistoryAction, RequestChanged, RequestView, ResponseReceived, SendRequested, now_ms,
};
use crate::theme;

/// Onde fica o workspace: `CAFFEINE_WORKSPACE` ou a pasta de dados do sistema.
pub fn default_workspace_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("CAFFEINE_WORKSPACE") {
        return dir.into();
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Caffeine")
        .join("workspaces")
        .join("default")
}

/// Item que um menu ou diálogo está alterando.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Item {
    Folder(Id),
    Request(Id),
}

const NO_ENV: &str = "Sem ambiente";

/// O que está sendo arrastado na árvore.
#[derive(Clone)]
struct Dragged {
    item: Item,
    label: SharedString,
    tag: Option<(SharedString, Hsla)>,
}

/// Onde o item arrastado foi solto.
#[derive(Clone, Copy)]
enum DropTarget {
    /// Dentro da pasta (ou na raiz), no fim.
    Into(Option<Id>),
    /// Logo antes desta request, na mesma pasta dela.
    Before(Id),
}

/// A "etiqueta" que acompanha o cursor durante o arraste.
struct DragPreview(Dragged);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        div()
            .h_flex()
            .gap_2()
            .px_3()
            .py_1()
            .rounded_md()
            .bg(t.popover)
            .border_1()
            .border_color(theme::brand())
            .shadow_md()
            .text_sm()
            .text_color(t.foreground)
            .when_some(self.0.tag.clone(), |d, (tag, color)| {
                d.child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(color)
                        .child(tag),
                )
            })
            .child(self.0.label.clone())
    }
}

pub struct Workspace {
    store: Store,
    name: String,
    folders: Vec<Folder>,
    expanded: HashSet<Id>,
    requests: Vec<Entity<RequestView>>,
    /// Tela de configurações da pasta aberta, criada ao selecionar.
    folder_view: Option<Entity<FolderView>>,
    selected: Option<Item>,
    environments: Vec<Environment>,
    active_env: Option<Id>,
    env_select: Entity<SelectState<SearchableVec<SharedString>>>,
    filter: Entity<InputState>,
    dirty: HashSet<Id>,
    save_task: Option<Task<()>>,
    error: Option<String>,
    _subs: Vec<Subscription>,
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let dir = default_workspace_dir();
        let (store, data) = match Store::open_with(&dir, "Meu workspace", VaultKind::System) {
            Ok((store, data)) => (store, data),
            Err(e) => panic!(
                "não foi possível abrir o workspace em {}: {e}",
                dir.display()
            ),
        };
        let data = if data.requests.is_empty() && data.folders.is_empty() {
            seed_examples(&store, data)
        } else {
            data
        };

        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filtrar"));
        let env_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(vec![SharedString::from(NO_ENV)]),
                Some(IndexPath::new(0)),
                window,
                cx,
            )
        });

        let mut this = Self {
            store,
            name: data.workspace.name.clone(),
            expanded: data.folders.iter().map(|f| f.id).collect(),
            folders: data.folders,
            requests: Vec::new(),
            folder_view: None,
            selected: None,
            environments: data.environments,
            active_env: data.local.active_environment,
            env_select,
            filter,
            dirty: HashSet::new(),
            save_task: None,
            error: None,
            _subs: Vec::new(),
        };
        let filter_sub = cx.observe(&this.filter, |_, _, cx| cx.notify());
        let env_sub = cx.subscribe_in(
            &this.env_select,
            window,
            |this, state, _: &SelectEvent<_>, _, cx| {
                let ix = state
                    .read(cx)
                    .selected_index(cx)
                    .map(|i| i.row)
                    .unwrap_or(0);
                this.active_env = this
                    .sub_environments()
                    .get(ix.wrapping_sub(1))
                    .map(|e| e.id);
                let state = LocalState {
                    active_environment: this.active_env,
                };
                if let Err(e) = this.store.save_local_state(&state) {
                    this.error = Some(e.to_string());
                }
                cx.notify();
            },
        );
        // Ao fechar o app, grava o que ainda estiver esperando a pausa de digitação.
        let quit_sub = cx.on_app_quit(|this, cx| {
            this.flush(cx);
            async {}
        });
        this._subs.extend([filter_sub, env_sub, quit_sub]);
        for req in &data.requests {
            this.add_view(req, window, cx);
        }
        this.selected = data.requests.first().map(|r| Item::Request(r.id));
        this.refresh_env_select(window, cx);
        this
    }

    fn sub_environments(&self) -> Vec<&Environment> {
        self.environments.iter().filter(|e| !e.is_base).collect()
    }

    fn refresh_env_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut names = vec![SharedString::from(NO_ENV)];
        names.extend(
            self.sub_environments()
                .iter()
                .map(|e| SharedString::from(e.name.clone())),
        );
        let active_ix = self
            .sub_environments()
            .iter()
            .position(|e| Some(e.id) == self.active_env)
            .map(|i| i + 1)
            .unwrap_or(0);
        if active_ix == 0 {
            self.active_env = None;
        }
        self.env_select.update(cx, |state, cx| {
            state.set_items(SearchableVec::new(names), window, cx);
            state.set_selected_index(Some(IndexPath::new(active_ix)), window, cx);
        });
    }

    fn add_view(
        &mut self,
        req: &Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<RequestView> {
        let view = cx.new(|cx| RequestView::new(req, window, cx));
        let id = req.id;
        self._subs
            .push(cx.subscribe(&view, move |this, _, _: &RequestChanged, cx| {
                this.mark_dirty(id, cx);
                cx.notify();
            }));
        self._subs.push(cx.subscribe_in(
            &view,
            window,
            |this, view, _: &SendRequested, window, cx| {
                let parent = view.read(cx).parent;
                let scope = scope_for(parent, &this.folders, &this.environments, this.active_env);
                let auth = inherited_auth(parent, &this.folders);
                let folders = this.folders.clone();
                view.update(cx, |v, cx| v.send_with(scope, auth, &folders, window, cx));
            },
        ));
        self._subs.push(
            cx.subscribe(&view, move |this, view, ev: &ResponseReceived, cx| {
                let r = &ev.response;
                let entry = NewEntry {
                    request_id: id,
                    sent_at_ms: now_ms(),
                    method: ev.method.clone(),
                    url: r.url.clone(),
                    status: r.status,
                    reason: r.reason.clone(),
                    http_version: r.http_version.clone(),
                    elapsed_ms: r.elapsed.as_millis() as u64,
                    headers: r.headers.clone(),
                    body: r.body.clone(),
                };
                let result = this.store.history().record(&entry);
                this.report(result.map(|_| ()));
                this.refresh_history(&view, cx);
            }),
        );
        self._subs.push(cx.subscribe_in(
            &view,
            window,
            move |this, view, ev: &HistoryAction, window, cx| match ev {
                HistoryAction::Open(hid) => this.open_history(view, *hid, window, cx),
                HistoryAction::Clear => {
                    let result = this.store.history().clear(id);
                    this.report(result);
                    view.update(cx, |v, cx| v.clear_response(cx));
                    this.refresh_history(view, cx);
                }
            },
        ));
        self._subs.push(cx.subscribe_in(
            &view,
            window,
            move |this, view, ev: &CurlPasted, window, cx| {
                let old = view.read(cx).to_request(cx);
                let mut req = (*ev.0).clone();
                req.id = old.id;
                req.parent = old.parent;
                req.order = old.order;
                if !old.name.starts_with("Nova request") {
                    req.name = old.name;
                }
                this.replace_request(req, window, cx);
                window.push_notification(Notification::success("cURL convertido em request."), cx);
            },
        ));
        // Ao abrir, a request mostra a última resposta recebida.
        self.refresh_history(&view, cx);
        let latest = self
            .store
            .history()
            .list(id)
            .ok()
            .and_then(|l| l.first().map(|h| h.id));
        if let Some(hid) = latest {
            self.open_history(&view, hid, window, cx);
        }
        self.requests.push(view.clone());
        view
    }

    /// Troca a request inteira (cURL colado): salva e recria a tela dela.
    fn replace_request(&mut self, req: Request, window: &mut Window, cx: &mut Context<Self>) {
        self.requests.retain(|v| v.read(cx).id != req.id);
        self.dirty.remove(&req.id);
        self.report(self.store.save_request(&req));
        self.add_view(&req, window, cx);
        self.selected = Some(Item::Request(req.id));
        cx.notify();
    }

    fn open_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = cx.new(|cx| ImportPanel::new(window, cx));
        let sub = cx.subscribe_in(
            &panel,
            window,
            |this, panel, ev: &ImportRequested, window, cx| match caffeine_import::import(&ev.0) {
                Ok(imported) => {
                    window.close_dialog(cx);
                    this.apply_import(imported, window, cx);
                }
                Err(e) => panel.update(cx, |p, cx| p.set_error(Some(e.to_string()), cx)),
            },
        );
        self._subs.push(sub);
        let first = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                let text = panel.read(cx).text_handle();
                text.focus_handle(cx).focus(window, cx);
            }
            dialog.title("Importar").w(px(720.)).child(panel.clone())
        });
    }

    /// Coloca o que foi importado no workspace. Coleções entram numa pasta nova
    /// na raiz, com as variáveis da coleção; um cURL vira uma request na pasta atual.
    fn apply_import(
        &mut self,
        imported: caffeine_import::Imported,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = imported.source;
        if source == caffeine_import::Source::Curl {
            let parent = self.target_folder(cx);
            for mut req in imported.requests {
                req.parent = parent;
                req.order = Id::new().to_string();
                self.report(self.store.save_request(&req));
                self.add_view(&req, window, cx);
                self.selected = Some(Item::Request(req.id));
            }
            if let Some(p) = parent {
                self.expanded.insert(p);
            }
            window.push_notification(
                Notification::success("Request criada a partir do cURL."),
                cx,
            );
            cx.notify();
            return;
        }

        let root = Folder {
            id: Id::new(),
            parent: None,
            order: Id::new().to_string(),
            name: imported
                .name
                .clone()
                .unwrap_or_else(|| format!("Importado do {}", source.label())),
            headers: vec![],
            auth: Auth::Inherit,
            variables: imported.variables.clone(),
        };
        self.report(self.store.save_folder(&root));
        self.expanded.insert(root.id);
        self.folders.push(root.clone());
        for mut f in imported.folders {
            if f.parent.is_none() {
                f.parent = Some(root.id);
            }
            self.report(self.store.save_folder(&f));
            self.folders.push(f);
        }
        let count = imported.requests.len();
        for mut r in imported.requests {
            if r.parent.is_none() {
                r.parent = Some(root.id);
            }
            self.report(self.store.save_request(&r));
            self.add_view(&r, window, cx);
        }
        let mut new_envs = 0;
        for mut env in imported.environments {
            if self.environments.iter().any(|e| e.name == env.name) {
                env.name = format!("{} ({})", env.name, root.name);
            }
            self.report(self.store.save_environment(&env));
            self.environments.push(env);
            new_envs += 1;
        }
        if new_envs > 0 {
            self.refresh_env_select(window, cx);
        }
        self.selected = Some(Item::Folder(root.id));

        let mut msg = format!(
            "{}: {} requests em \"{}\"",
            source.label(),
            count,
            root.name
        );
        if new_envs > 0 {
            msg.push_str(&format!(", {new_envs} ambiente(s)"));
        }
        msg.push('.');
        window.push_notification(Notification::success(msg), cx);
        for w in imported.warnings {
            window.push_notification(Notification::warning(w), cx);
        }
        cx.notify();
    }

    fn refresh_history(&mut self, view: &Entity<RequestView>, cx: &mut Context<Self>) {
        let id = view.read(cx).id;
        match self.store.history().list(id) {
            Ok(list) => view.update(cx, |v, cx| v.set_history(list, cx)),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn open_history(
        &mut self,
        view: &Entity<RequestView>,
        hid: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.store.history().get(hid) {
            Ok(Some(h)) => {
                let e = h.entry;
                let res = caffeine_http::Response {
                    status: e.status,
                    reason: e.reason,
                    http_version: e.http_version,
                    headers: e.headers,
                    body: e.body,
                    elapsed: Duration::from_millis(e.elapsed_ms),
                    url: e.url,
                };
                view.update(cx, |v, cx| {
                    v.show_response(res, Some(e.sent_at_ms), window, cx)
                });
            }
            Ok(None) => {}
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn view(&self, id: Id, cx: &App) -> Option<Entity<RequestView>> {
        self.requests.iter().find(|v| v.read(cx).id == id).cloned()
    }

    /// Salva as requests alteradas depois de uma pausa curta na digitação.
    fn mark_dirty(&mut self, id: Id, cx: &mut Context<Self>) {
        self.dirty.insert(id);
        if self.save_task.is_none() {
            self.save_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                let _ = this.update(cx, |this, cx| this.flush(cx));
            }));
        }
    }

    fn flush(&mut self, cx: &mut Context<Self>) {
        self.save_task = None;
        for id in std::mem::take(&mut self.dirty) {
            if let Some(view) = self.view(id, cx) {
                let req = view.read(cx).to_request(cx);
                if let Err(e) = self.store.save_request(&req) {
                    self.error = Some(e.to_string());
                }
            }
        }
        cx.notify();
    }

    fn report<T>(&mut self, result: caffeine_store::Result<T>) {
        if let Err(e) = result {
            self.error = Some(e.to_string());
        }
    }

    /// Pasta onde itens novos entram: a pasta selecionada ou a pasta da request selecionada.
    fn target_folder(&self, cx: &App) -> Option<Id> {
        match self.selected {
            Some(Item::Folder(id)) => Some(id),
            Some(Item::Request(id)) => self.view(id, cx).and_then(|v| v.read(cx).parent),
            None => None,
        }
    }

    fn new_request(&mut self, parent: Option<Id>, window: &mut Window, cx: &mut Context<Self>) {
        self.new_request_of(parent, Protocol::Http, window, cx)
    }

    fn new_request_of(
        &mut self,
        parent: Option<Id>,
        protocol: Protocol,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = match protocol {
            Protocol::Http => "Nova request",
            Protocol::WebSocket => "Novo WebSocket",
            Protocol::Grpc => "Nova chamada gRPC",
        };
        let mut req = blank_request(parent, name);
        req.protocol = protocol;
        match protocol {
            Protocol::Http => {}
            Protocol::WebSocket => {
                req.url = "ws://localhost:8080".into();
                req.body = Body::Json {
                    text: "{\n  \"tipo\": \"ping\"\n}".into(),
                };
            }
            Protocol::Grpc => {
                req.url = "localhost:50051".into();
                req.grpc = Some(Default::default());
                req.body = Body::Json { text: "{}".into() };
            }
        }
        self.report(self.store.save_request(&req));
        self.add_view(&req, window, cx);
        if let Some(p) = parent {
            self.expanded.insert(p);
        }
        self.selected = Some(Item::Request(req.id));
        cx.notify();
    }

    fn new_folder(&mut self, parent: Option<Id>, cx: &mut Context<Self>) {
        let folder = Folder {
            id: Id::new(),
            parent,
            order: Id::new().to_string(),
            name: "Nova pasta".into(),
            headers: vec![],
            auth: Auth::Inherit,
            variables: vec![],
        };
        self.report(self.store.save_folder(&folder));
        if let Some(p) = parent {
            self.expanded.insert(p);
        }
        self.expanded.insert(folder.id);
        self.selected = Some(Item::Folder(folder.id));
        self.folders.push(folder);
        cx.notify();
    }

    fn duplicate_request(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.view(id, cx) else {
            return;
        };
        let mut req = view.read(cx).to_request(cx);
        req.id = Id::new();
        req.order = Id::new().to_string();
        req.name = format!("{} (cópia)", req.name);
        self.report(self.store.save_request(&req));
        self.add_view(&req, window, cx);
        self.selected = Some(Item::Request(req.id));
        cx.notify();
    }

    fn delete(&mut self, item: Item, cx: &mut Context<Self>) {
        match item {
            Item::Request(id) => {
                self.requests.retain(|v| v.read(cx).id != id);
                self.dirty.remove(&id);
                self.report(self.store.delete_request(id));
                self.report(self.store.history().clear(id));
            }
            Item::Folder(id) => {
                let doomed = descendant_folders(id, &self.folders);
                let requests: Vec<Id> = self
                    .requests
                    .iter()
                    .map(|v| v.read(cx))
                    .filter(|v| v.parent.is_some_and(|p| doomed.contains(&p)))
                    .map(|v| v.id)
                    .collect();
                for rid in requests {
                    self.delete(Item::Request(rid), cx);
                }
                for fid in &doomed {
                    self.report(self.store.delete_folder(*fid));
                }
                self.folders.retain(|f| !doomed.contains(&f.id));
            }
        }
        if self.selected == Some(item) || !self.item_exists(self.selected, cx) {
            self.selected = self.requests.first().map(|v| Item::Request(v.read(cx).id));
        }
        cx.notify();
    }

    /// Move uma request ou pasta na árvore e salva o que mudou.
    fn move_item(&mut self, item: Item, target: DropTarget, cx: &mut Context<Self>) {
        match (item, target) {
            (Item::Request(id), DropTarget::Before(other)) if id == other => {}
            (Item::Request(id), DropTarget::Into(parent)) => {
                if let Some(view) = self.view(id, cx) {
                    view.update(cx, |v, _| {
                        v.parent = parent;
                        v.order = Id::new().to_string();
                    });
                    self.mark_dirty(id, cx);
                }
                if let Some(p) = parent {
                    self.expanded.insert(p);
                }
            }
            (Item::Request(id), DropTarget::Before(other)) => {
                let Some(parent) = self.view(other, cx).map(|v| v.read(cx).parent) else {
                    return;
                };
                let mut siblings: Vec<Entity<RequestView>> = self
                    .requests
                    .iter()
                    .filter(|v| {
                        let v = v.read(cx);
                        v.parent == parent && v.id != id
                    })
                    .cloned()
                    .collect();
                siblings.sort_by(|a, b| a.read(cx).order.cmp(&b.read(cx).order));
                let Some(moving) = self.view(id, cx) else {
                    return;
                };
                let at = siblings
                    .iter()
                    .position(|v| v.read(cx).id == other)
                    .unwrap_or(siblings.len());
                siblings.insert(at, moving);
                // Renumera a pasta inteira com IDs crescentes: a ordem fica estável e simples.
                let mut generator = ulid::Generator::new();
                for view in siblings {
                    let order = generator
                        .generate()
                        .map(|u| u.to_string())
                        .unwrap_or_default();
                    let vid = view.update(cx, |v, _| {
                        v.parent = parent;
                        v.order = order;
                        v.id
                    });
                    self.mark_dirty(vid, cx);
                }
            }
            (Item::Folder(id), target) => {
                let parent = match target {
                    DropTarget::Into(p) => p,
                    DropTarget::Before(rid) => match self.view(rid, cx) {
                        Some(v) => v.read(cx).parent,
                        None => return,
                    },
                };
                // Uma pasta não pode entrar nela mesma nem numa filha.
                if parent.is_some_and(|p| descendant_folders(id, &self.folders).contains(&p)) {
                    return;
                }
                let Some(f) = self.folders.iter_mut().find(|f| f.id == id) else {
                    return;
                };
                if f.parent == parent {
                    return;
                }
                f.parent = parent;
                f.order = Id::new().to_string();
                let f = f.clone();
                self.report(self.store.save_folder(&f));
                if let Some(v) = self.folder_view.clone()
                    && v.read(cx).id() == id
                {
                    v.update(cx, |v, cx| v.sync_meta(&f, cx));
                }
                if let Some(p) = parent {
                    self.expanded.insert(p);
                }
            }
        }
        cx.notify();
    }

    fn item_exists(&self, item: Option<Item>, cx: &App) -> bool {
        match item {
            Some(Item::Folder(id)) => self.folders.iter().any(|f| f.id == id),
            Some(Item::Request(id)) => self.view(id, cx).is_some(),
            None => true,
        }
    }

    fn item_name(&self, item: Item, cx: &App) -> String {
        match item {
            Item::Folder(id) => self
                .folders
                .iter()
                .find(|f| f.id == id)
                .map(|f| f.name.clone()),
            Item::Request(id) => self.view(id, cx).map(|v| v.read(cx).name().to_string()),
        }
        .unwrap_or_default()
    }

    fn rename(&mut self, item: Item, name: String, cx: &mut Context<Self>) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        match item {
            Item::Folder(id) => {
                if let Some(f) = self.folders.iter_mut().find(|f| f.id == id) {
                    f.name = name;
                    let f = f.clone();
                    self.report(self.store.save_folder(&f));
                    if let Some(v) = self.folder_view.clone()
                        && v.read(cx).id() == id
                    {
                        v.update(cx, |v, cx| v.sync_meta(&f, cx));
                    }
                }
            }
            Item::Request(id) => {
                if let Some(view) = self.view(id, cx) {
                    view.update(cx, |v, cx| v.set_name(name, cx));
                }
            }
        }
        cx.notify();
    }

    fn open_rename_dialog(&mut self, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.item_name(item, cx);
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current));
        // Enter no campo também salva.
        let enter = cx.subscribe_in(
            &input,
            window,
            move |this, input, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    let name = input.read(cx).value().to_string();
                    this.rename(item, name, cx);
                    window.close_dialog(cx);
                }
            },
        );
        self._subs.push(enter);
        let ws = cx.entity().downgrade();
        let first = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                input.focus_handle(cx).focus(window, cx);
            }
            let (ws, input) = (ws.clone(), input.clone());
            dialog
                .title("Renomear")
                .w(px(420.))
                .child(Input::new(&input))
                .child(div().h_flex().justify_end().gap_2().pt_3().child(
                    Button::new("rename-ok").primary().label("Salvar").on_click(
                        move |_, window, cx| {
                            let name = input.read(cx).value().to_string();
                            let _ = ws.update(cx, |this, cx| this.rename(item, name, cx));
                            window.close_dialog(cx);
                        },
                    ),
                ))
        });
    }

    fn open_delete_dialog(&mut self, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.item_name(item, cx);
        let what = match item {
            Item::Folder(_) => format!("Excluir a pasta \"{name}\" e tudo o que está dentro dela?"),
            Item::Request(_) => format!("Excluir a request \"{name}\"?"),
        };
        let ws = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let ws = ws.clone();
            dialog
                .title("Excluir")
                .w(px(420.))
                .child(what.clone())
                .child(div().h_flex().justify_end().gap_2().pt_3().child(
                    Button::new("delete-ok").danger().label("Excluir").on_click(
                        move |_, window, cx| {
                            let _ = ws.update(cx, |this, cx| this.delete(item, cx));
                            window.close_dialog(cx);
                        },
                    ),
                ))
        });
    }

    fn open_environments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let note = match self.store.vault_fallback() {
            None => format!(
                "Variáveis secretas ficam no {} e não sincronizam.",
                self.store.vault_label()
            ),
            Some(_) => "Cofre do sistema indisponível: variáveis secretas ficam só nesta máquina, em .local/."
                .to_string(),
        };
        let editor = cx.new(|cx| EnvEditor::new(&self.environments, note, window, cx));
        let sub = cx.subscribe_in(
            &editor,
            window,
            |this, editor, _: &EnvironmentsChanged, window, cx| {
                let updated = editor.read(cx).environments(cx);
                let mut results = Vec::new();
                for old in &this.environments {
                    if !updated.iter().any(|e| e.id == old.id) {
                        results.push(this.store.delete_environment(old.id));
                    }
                }
                for env in &updated {
                    if this.environments.iter().find(|e| e.id == env.id) != Some(env) {
                        results.push(this.store.save_environment(env));
                    }
                }
                for r in results {
                    this.report(r);
                }
                this.environments = updated;
                this.refresh_env_select(window, cx);
                cx.notify();
            },
        );
        self._subs.push(sub);
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title("Gerenciar ambientes")
                .w(px(860.))
                .child(editor.clone())
                .child(
                    div().h_flex().justify_end().pt_3().child(
                        Button::new("envs-done")
                            .primary()
                            .label("Concluído")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
                )
        });
    }

    fn item_menu(
        &self,
        item: Item,
        cx: &mut Context<Self>,
    ) -> impl Fn(
        gpui_kit::component::menu::PopupMenu,
        &mut Window,
        &mut Context<gpui_kit::component::menu::PopupMenu>,
    ) -> gpui_kit::component::menu::PopupMenu
    + 'static {
        let ws = cx.entity().downgrade();
        move |menu, _, _| {
            let action = |label: &'static str, f: fn(&mut Workspace, Item, &mut Window, &mut Context<Workspace>)| {
                let ws = ws.clone();
                PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    let _ = ws.update(cx, |this, cx| f(this, item, window, cx));
                })
            };
            let mut menu = menu;
            if let Item::Folder(_) = item {
                menu = menu
                    .item(action("Nova request aqui", |this, item, w, cx| {
                        if let Item::Folder(id) = item {
                            this.new_request(Some(id), w, cx)
                        }
                    }))
                    .item(action("Nova pasta aqui", |this, item, _, cx| {
                        if let Item::Folder(id) = item {
                            this.new_folder(Some(id), cx)
                        }
                    }))
                    .separator();
            }
            menu = menu.item(action("Renomear", |this, item, w, cx| {
                this.open_rename_dialog(item, w, cx)
            }));
            if let Item::Request(_) = item {
                menu = menu.item(action("Duplicar", |this, item, w, cx| {
                    if let Item::Request(id) = item {
                        this.duplicate_request(id, w, cx)
                    }
                }));
            }
            menu.separator().item(
                action("Excluir", |this, item, w, cx| {
                    this.open_delete_dialog(item, w, cx)
                })
                .danger(),
            )
        }
    }

    fn request_row(
        &self,
        view: &Entity<RequestView>,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let v = view.read(cx);
        let (id, name) = (v.id, v.name());
        let (tag, tag_color) = theme::request_tag(v.protocol(), v.method(cx));
        let selected = self.selected == Some(Item::Request(id));
        let t = cx.theme();
        let (fg, active_bg, hover_bg) = (t.sidebar_foreground, t.sidebar_accent, t.list_hover);
        let menu = self.item_menu(Item::Request(id), cx);
        div()
            .id(SharedString::from(format!("req-{id}")))
            .h_flex()
            .h(px(30.))
            .flex_shrink_0()
            .pl(px(10. + depth as f32 * 18.))
            .pr_3()
            .gap_2()
            .items_center()
            .cursor_pointer()
            .text_sm()
            .border_l_2()
            .border_color(transparent_black())
            .when(selected, |d| d.bg(active_bg).border_color(theme::brand()))
            .when(!selected, |d| d.hover(|s| s.bg(hover_bg)))
            .child(
                div()
                    .w(px(44.))
                    .flex_shrink_0()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(tag_color)
                    .child(tag),
            )
            .child(div().flex_1().truncate().text_color(fg).child(name.clone()))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = Some(Item::Request(id));
                cx.notify();
            }))
            .on_drag(
                Dragged {
                    item: Item::Request(id),
                    label: name,
                    tag: Some((tag.into(), tag_color)),
                },
                |d, _, _, cx| cx.new(|_| DragPreview(d.clone())),
            )
            .drag_over::<Dragged>(|style, _, _, _| style.border_t_2().border_color(theme::brand()))
            .on_drop(cx.listener(move |this, d: &Dragged, _, cx| {
                this.move_item(d.item, DropTarget::Before(id), cx)
            }))
            .context_menu(menu)
            .into_any_element()
    }

    fn folder_row(&self, folder: &Folder, depth: usize, cx: &mut Context<Self>) -> AnyElement {
        let id = folder.id;
        let open = self.expanded.contains(&id);
        let selected = self.selected == Some(Item::Folder(id));
        let t = cx.theme();
        let (fg, muted, active_bg, hover_bg) = (
            t.sidebar_foreground,
            t.muted_foreground,
            t.sidebar_accent,
            t.list_hover,
        );
        let menu = self.item_menu(Item::Folder(id), cx);
        div()
            .id(SharedString::from(format!("folder-{id}")))
            .h_flex()
            .h(px(30.))
            .flex_shrink_0()
            .pl(px(10. + depth as f32 * 18.))
            .pr_3()
            .gap_2()
            .items_center()
            .cursor_pointer()
            .text_sm()
            .border_l_2()
            .border_color(transparent_black())
            .when(selected, |d| d.bg(active_bg).border_color(theme::brand()))
            .when(!selected, |d| d.hover(|s| s.bg(hover_bg)))
            .child(
                Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .xsmall()
                .text_color(muted),
            )
            .child(
                Icon::new(if open {
                    IconName::FolderOpen
                } else {
                    IconName::Folder
                })
                .small()
                .text_color(theme::brand().opacity(if selected { 1.0 } else { 0.75 })),
            )
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .text_color(fg)
                    .font_weight(FontWeight::MEDIUM)
                    .child(folder.name.clone()),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.expanded.remove(&id) {
                    this.expanded.insert(id);
                }
                this.selected = Some(Item::Folder(id));
                cx.notify();
            }))
            .on_drag(
                Dragged {
                    item: Item::Folder(id),
                    label: folder.name.clone().into(),
                    tag: None,
                },
                |d, _, _, cx| cx.new(|_| DragPreview(d.clone())),
            )
            .drag_over::<Dragged>(move |style, _, _, _| {
                style
                    .bg(theme::brand().opacity(0.18))
                    .border_l_2()
                    .border_color(theme::brand())
            })
            .on_drop(cx.listener(move |this, d: &Dragged, _, cx| {
                this.move_item(d.item, DropTarget::Into(Some(id)), cx)
            }))
            .context_menu(menu)
            .into_any_element()
    }

    fn tree_rows(
        &self,
        parent: Option<Id>,
        depth: usize,
        out: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        let mut folders: Vec<Folder> = self
            .folders
            .iter()
            .filter(|f| f.parent == parent)
            .cloned()
            .collect();
        folders.sort_by(|a, b| a.order.cmp(&b.order));
        for folder in &folders {
            out.push(self.folder_row(folder, depth, cx));
            if self.expanded.contains(&folder.id) && depth < 32 {
                self.tree_rows(Some(folder.id), depth + 1, out, cx);
            }
        }
        let mut views: Vec<Entity<RequestView>> = self
            .requests
            .iter()
            .filter(|v| v.read(cx).parent == parent)
            .cloned()
            .collect();
        views.sort_by(|a, b| a.read(cx).order.cmp(&b.read(cx).order));
        for view in &views {
            out.push(self.request_row(view, depth, cx));
        }
    }

    fn render_sidebar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _ = window;
        let filter = self.filter.read(cx).value().to_lowercase();
        let mut rows = Vec::new();
        if filter.is_empty() {
            self.tree_rows(None, 0, &mut rows, cx);
        } else {
            let matching: Vec<Entity<RequestView>> = self
                .requests
                .iter()
                .filter(|v| v.read(cx).name().to_lowercase().contains(&filter))
                .cloned()
                .collect();
            for view in &matching {
                rows.push(self.request_row(view, 0, cx));
            }
        }
        let t = cx.theme();
        let (sidebar_bg, border, muted) = (t.sidebar, t.sidebar_border, t.muted_foreground);
        let ws = cx.entity().downgrade();
        // Posição do ambiente ativo na lista completa (Base = 0), para a cor do marcador.
        let active_env_ix = self
            .active_env
            .and_then(|id| self.environments.iter().position(|e| e.id == id));

        div()
            .v_flex()
            .size_full()
            .bg(sidebar_bg)
            .border_r_1()
            .border_color(border)
            .child(
                div()
                    .h_flex()
                    .h(px(48.))
                    .flex_shrink_0()
                    .px_3()
                    .gap_2()
                    .items_center()
                    .bg(theme::brand())
                    .text_color(black())
                    .font_weight(FontWeight::BOLD)
                    .child("☕ Caffeine")
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::NORMAL)
                            .truncate()
                            .child(self.name.clone()),
                    ),
            )
            .child(
                div()
                    .h_flex()
                    .h(px(40.))
                    .flex_shrink_0()
                    .pl_1()
                    .pr_2()
                    .gap_1()
                    .items_center()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .ml_2()
                            .size(px(8.))
                            .rounded_full()
                            .when_some(active_env_ix, |d, ix| d.bg(theme::env_color(ix, false)))
                            .when(active_env_ix.is_none(), |d| {
                                d.border_1().border_color(muted)
                            }),
                    )
                    .child(
                        div().flex_1().h(px(32.)).child(
                            Select::new(&self.env_select)
                                .appearance(false)
                                .w_full()
                                .h(px(32.)),
                        ),
                    )
                    .child(
                        Button::new("manage-envs")
                            .ghost()
                            .small()
                            .label("Editar")
                            .text_color(muted)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_environments(window, cx)
                            })),
                    ),
            )
            .child(
                div()
                    .h_flex()
                    .p_2()
                    .gap_2()
                    .flex_shrink_0()
                    .child(div().flex_1().child(Input::new(&self.filter).small()))
                    .child(Button::new("new-item").small().label("+").dropdown_menu(
                        move |menu, _, _| {
                            let (b, c) = (ws.clone(), ws.clone());
                            let new = |label: &'static str, protocol: Protocol| {
                                let ws = ws.clone();
                                PopupMenuItem::new(label).on_click(move |_, window, cx| {
                                    let _ = ws.update(cx, |this, cx| {
                                        let parent = this.target_folder(cx);
                                        this.new_request_of(parent, protocol, window, cx)
                                    });
                                })
                            };
                            menu.item(new("Nova request HTTP", Protocol::Http))
                                .item(new("Novo WebSocket", Protocol::WebSocket))
                                .item(new("Nova chamada gRPC", Protocol::Grpc))
                                .item(PopupMenuItem::new("Nova pasta").on_click(move |_, _, cx| {
                                    let _ = b.update(cx, |this, cx| {
                                        let parent = this.target_folder(cx);
                                        this.new_folder(parent, cx)
                                    });
                                }))
                                .separator()
                                .item(PopupMenuItem::new("Importar…").on_click(
                                    move |_, window, cx| {
                                        let _ =
                                            c.update(cx, |this, cx| this.open_import(window, cx));
                                    },
                                ))
                        },
                    )),
            )
            .child(
                div()
                    .id("tree")
                    .flex_1()
                    .overflow_y_scroll()
                    .v_flex()
                    .children(rows)
                    // Área livre abaixo da árvore: soltar aqui leva para a raiz.
                    .child(
                        div()
                            .id("tree-root-drop")
                            .flex_1()
                            .min_h(px(48.))
                            .drag_over::<Dragged>(|style, _, _, _| {
                                style.bg(theme::brand().opacity(0.10))
                            })
                            .on_drop(cx.listener(|this, d: &Dragged, _, cx| {
                                this.move_item(d.item, DropTarget::Into(None), cx)
                            })),
                    ),
            )
            .when_some(self.error.clone(), |d, err| {
                d.child(
                    div()
                        .id("store-error")
                        .p_2()
                        .text_xs()
                        .text_color(theme::error())
                        .cursor_pointer()
                        .child(err)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.error = None;
                            cx.notify();
                        })),
                )
            })
    }
}

impl Workspace {
    /// Tela da pasta selecionada; recriada quando a seleção muda de pasta.
    fn folder_view_for(
        &mut self,
        id: Id,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<FolderView>> {
        if let Some(v) = &self.folder_view
            && v.read(cx).id() == id
        {
            return Some(v.clone());
        }
        let folder = self.folders.iter().find(|f| f.id == id)?.clone();
        let view = cx.new(|cx| FolderView::new(&folder, window, cx));
        self._subs
            .push(cx.subscribe(&view, |this, view, _: &FolderChanged, cx| {
                let updated = view.read(cx).to_folder(cx);
                if let Some(f) = this.folders.iter_mut().find(|f| f.id == updated.id) {
                    *f = updated.clone();
                }
                this.report(this.store.save_folder(&updated));
                cx.notify();
            }));
        self.folder_view = Some(view.clone());
        Some(view)
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let main = match self.selected {
            Some(Item::Request(id)) => self.view(id, cx).map(|v| v.into_any_element()),
            Some(Item::Folder(id)) => self
                .folder_view_for(id, window, cx)
                .map(|v| v.into_any_element()),
            None => None,
        };
        let muted = cx.theme().muted_foreground;
        let main = match main {
            Some(el) => el,
            None => div()
                .size_full()
                .v_flex()
                .items_center()
                .justify_center()
                .gap_2()
                .text_color(muted)
                .child(div().text_lg().text_color(theme::brand()).child("☕"))
                .child("Selecione uma request ou crie uma nova com o +")
                .into_any_element(),
        };
        div()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                h_resizable("workspace")
                    .child(
                        resizable_panel()
                            .size(px(260.))
                            .size_range(px(180.)..px(420.))
                            .child(self.render_sidebar(window, cx)),
                    )
                    .child(resizable_panel().child(main)),
            )
    }
}

fn blank_request(parent: Option<Id>, name: &str) -> Request {
    blank_request_ordered(parent, name, Id::new().to_string())
}

fn blank_request_ordered(parent: Option<Id>, name: &str, order: String) -> Request {
    Request {
        protocol: Default::default(),
        grpc: None,
        id: Id::new(),
        parent,
        order,
        name: name.into(),
        method: Method::Get,
        url: String::new(),
        path_params: vec![],
        query: vec![],
        headers: vec![],
        body: Body::None,
        auth: Auth::Inherit,
    }
}

/// Primeira execução: uma pasta de exemplos e dois ambientes usando `{{ base_url }}`.
fn seed_examples(store: &Store, mut data: WorkspaceData) -> WorkspaceData {
    let var = |k: &str, v: &str| Variable {
        key: k.into(),
        value: v.into(),
        secret: false,
        enabled: true,
    };
    if let Some(base) = data.environments.iter_mut().find(|e| e.is_base) {
        base.variables = vec![var("base_url", "https://jsonplaceholder.typicode.com")];
        let _ = store.save_environment(base);
    }
    let local = Environment {
        id: Id::new(),
        name: "Local".into(),
        is_base: false,
        color: None,
        variables: vec![var("base_url", "http://localhost:9000")],
    };
    let _ = store.save_environment(&local);
    data.environments.push(local);

    let folder = Folder {
        id: Id::new(),
        parent: None,
        order: Id::new().to_string(),
        name: "Exemplos".into(),
        headers: vec![],
        auth: Auth::Inherit,
        variables: vec![],
    };
    let _ = store.save_folder(&folder);

    // Gerador monotônico: as três requests nascem no mesmo milissegundo.
    let mut order = ulid::Generator::new();
    let mut next = || order.generate().map(|u| u.to_string()).unwrap_or_default();
    let mut get = blank_request_ordered(Some(folder.id), "Buscar todo", next());
    get.url = "{{ base_url }}/todos/:id".into();
    get.path_params = vec![KeyValue {
        key: "id".into(),
        value: "1".into(),
        enabled: true,
    }];
    let mut post = blank_request_ordered(Some(folder.id), "Criar post", next());
    post.method = Method::Post;
    post.url = "{{ base_url }}/posts".into();
    post.headers = vec![KeyValue {
        key: "Accept".into(),
        value: "application/json".into(),
        enabled: true,
    }];
    post.body = Body::Json {
        text: "{\n  \"title\": \"Olá do Caffeine\",\n  \"userId\": 1\n}".into(),
    };
    let mut users = blank_request_ordered(Some(folder.id), "Listar usuários", next());
    users.url = "{{ base_url }}/users".into();
    for r in [&get, &post, &users] {
        let _ = store.save_request(r);
    }
    data.folders.push(folder);
    data.requests = vec![get, post, users];
    data
}
