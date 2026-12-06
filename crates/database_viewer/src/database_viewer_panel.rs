use gpui::WeakEntity;
use gpui::*;
use std::collections::{HashMap, HashSet};
use ui::{Button, IconButton, IconName, IconSize, Label, LabelSize, prelude::*};
use ui_input::InputField;

use crate::engines::{ColumnInfo, TableDataQuery, engine_for};
use crate::models::*;

use task::{
    HideStrategy, RevealStrategy, RevealTarget, SaveStrategy, Shell, SpawnInTerminal, TaskId,
};
use terminal_view::terminal_panel::TerminalPanel;
use workspace::Workspace;
use workspace::dock::{DockPosition, Panel, PanelEvent};

pub struct DatabaseViewerPanel {
    focus_handle: FocusHandle,
    workspace: WeakEntity<Workspace>,
    hosts: Vec<HostConfig>,
    status: String,

    // Форма добавления
    show_add_form: bool,
    new_name_input: Option<Entity<InputField>>,
    new_conn_str_input: Option<Entity<InputField>>,

    // Tree state (keyed by HostConfig.id)
    expanded_hosts: HashMap<String, bool>,
    schemas: HashMap<String, Vec<String>>,
    loading_hosts: HashSet<String>,

    tables: HashMap<String, HashMap<String, Vec<String>>>, // host_id → schema → таблицы
    expanded_schemas: HashMap<String, HashSet<String>>,    // host_id → множество раскрытых схем
    loading_tables: HashSet<String>,                       // composite key "host_id|schema"
}

impl DatabaseViewerPanel {
    pub fn new(cx: &mut Context<Self>, workspace: Entity<Workspace>) -> Self {
        let hosts = DatabaseViewerHosts::load()
            .map(|h| h.hosts)
            .unwrap_or_else(|_| cx.global::<DatabaseViewerHosts>().hosts.clone());

        let mut this = Self {
            focus_handle: cx.focus_handle(),
            workspace: workspace.downgrade(),
            hosts,
            status: "Ready to work".to_string(),

            show_add_form: false,
            new_name_input: None,
            new_conn_str_input: None,

            expanded_hosts: HashMap::new(),
            schemas: HashMap::new(),
            loading_hosts: HashSet::new(),

            tables: HashMap::new(),
            expanded_schemas: HashMap::new(),
            loading_tables: HashSet::new(),
        };

        if this.hosts.is_empty() {
            this.hosts.push(HostConfig::new(
                "Example Local PG".to_string(),
                DatabaseEngineKind::Postgres,
                "postgresql://user:password@127.0.0.1:5432/postgres".to_string(),
            ));
        }
        this.save_hosts(cx);

        this
    }

    fn save_hosts(&self, cx: &mut Context<Self>) {
        cx.global_mut::<DatabaseViewerHosts>().hosts.clone_from(&self.hosts);
        let hosts_to_save = DatabaseViewerHosts { hosts: self.hosts.clone() };
        if let Err(e) = hosts_to_save.save() {
            eprintln!("Failed to save hosts: {}", e);
        }
    }

    fn ensure_input_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.new_name_input.is_none() {
            self.new_name_input = Some(cx.new(|cx| InputField::new(window, cx, "Display name")));
        }
        if self.new_conn_str_input.is_none() {
            self.new_conn_str_input = Some(cx.new(|cx| {
                InputField::new(
                    window,
                    cx,
                    "postgresql://user:password@127.0.0.1:5432/postgres",
                )
            }));
        }
    }

    fn toggle_add_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_add_form = !self.show_add_form;
        if self.show_add_form {
            self.ensure_input_fields(window, cx);
        }
        cx.notify();
    }

    fn close_add_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_add_form = false;

        if let Some(input) = &self.new_name_input {
            input.update(cx, |i, cx| i.set_text("", window, cx));
        }
        if let Some(input) = &self.new_conn_str_input {
            input.update(cx, |i, cx| i.set_text("", window, cx));
        }
        cx.notify();
    }

    fn add_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .new_name_input
            .as_ref()
            .map(|i| i.read(cx).text(cx).trim().to_string())
            .unwrap_or_default();

        if name.is_empty() {
            self.status = " Enter display name".to_string();
            cx.notify();
            return;
        }

        let connection_string = self
            .new_conn_str_input
            .as_ref()
            .map(|i| i.read(cx).text(cx).trim().to_string())
            .unwrap_or_default();

        if connection_string.is_empty() {
            self.status = " Enter connection string".to_string();
            cx.notify();
            return;
        }

        let new_host = HostConfig::new(name, DatabaseEngineKind::Postgres, connection_string);

        self.hosts.push(new_host);
        self.save_hosts(cx);
        self.status = format!(" Connection added ({} total)", self.hosts.len());
        self.close_add_form(window, cx);
        cx.notify();
    }

    // === Tree logic ===
    fn toggle_host(&mut self, host_id: String, _window: &mut Window, cx: &mut Context<Self>) {
        let expanded = self
            .expanded_hosts
            .entry(host_id.clone())
            .or_insert(false);
        *expanded = !*expanded;

        if *expanded
            && !self.schemas.contains_key(&host_id)
            && !self.loading_hosts.contains(&host_id)
        {
            self.fetch_schemas(host_id, cx);
        }
        cx.notify();
    }

    fn fetch_schemas(&mut self, host_id: String, cx: &mut Context<Self>) {
        self.loading_hosts.insert(host_id.clone());
        cx.notify();

        if let Some(host) = self.hosts.iter().find(|h| h.id == host_id).cloned() {
            let host_id_clone = host_id.clone();

            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        engine_for(host.engine).list_schemas(&host.connection_string)
                    })
                    .await;

                let _ = this.update(cx, |panel: &mut Self, cx: &mut Context<Self>| {
                    match result {
                        Ok(schemas) => {
                            panel.schemas.insert(host_id_clone.clone(), schemas);
                        }
                        Err(err) => {
                            panel.status = format!(" {}", err);
                        }
                    }
                    panel.loading_hosts.remove(&host_id_clone);
                    cx.notify();
                });
            })
            .detach();
        } else {
            self.loading_hosts.remove(&host_id);
            cx.notify();
        }
    }

    fn toggle_schema(&mut self, host_id: String, schema: String, _window: &mut Window, cx: &mut Context<Self>) {
        let expanded = self
            .expanded_schemas
            .entry(host_id.clone())
            .or_default();

        let was_expanded = expanded.contains(&schema);

        if was_expanded {
            expanded.remove(&schema);
        } else {
            expanded.insert(schema.clone());

            // Загружаем таблицы, если ещё нет
            let key = format!("{}|{}", host_id, schema);
            if !self.loading_tables.contains(&key)
                && !self.tables.get(&host_id).and_then(|m| m.get(&schema)).is_some()
            {
                self.fetch_tables(host_id.clone(), schema.clone(), cx);
            }
        }
        cx.notify();
    }

    fn open_table_data(
        &mut self,
        host_id: String,
        schema: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace.upgrade() else {
            self.status = " Workspace unavailable".to_string();
            cx.notify();
            return;
        };

        if let Some(host_config) = self.hosts.iter().find(|h| h.id == host_id).cloned() {
            let schema_clone = schema.clone();
            let table_clone = table.clone();
            let host_config_clone = host_config.clone();

            workspace.update(cx, |workspace, cx| {
                let item = cx.new(|cx| {
                    SqlTableDataView::new(host_config_clone, schema_clone, table_clone, cx)
                });

                workspace.add_item_to_active_pane(
                    Box::new(item) as Box<dyn workspace::ItemHandle>,
                    None,
                    true,
                    window,
                    cx,
                );
            });

            self.status = format!(" Table is opened: {}.{}", schema, table);
        } else {
            self.status = " Connection not found".to_string();
        }

        cx.notify();
    }

    fn open_table_ddl(
        &mut self,
        host_id: String,
        schema: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host_config) = self.hosts.iter().find(|h| h.id == host_id).cloned() else {
            self.status = " Connection not found".to_string();
            cx.notify();
            return;
        };

        let full_name = format!("DDL: {}.{}", schema, table);
        let loading_text = " DDL generation for table...\n\nWait...".to_string();

        let ddl_viewer = cx.new(|cx| DdlViewer::new(full_name.clone(), loading_text, cx));
        let ddl_viewer_weak = ddl_viewer.downgrade();

        // Открываем вкладку
        if let Some(workspace) = self.workspace.upgrade() {
            workspace.update(cx, |workspace, cx| {
                workspace.add_item_to_active_pane(
                    Box::new(ddl_viewer) as Box<dyn workspace::ItemHandle>,
                    None,
                    true,
                    window,
                    cx,
                );
            });
        }

        self.status = format!(" DDL generation for {}.{} started", schema, table);
        cx.notify();

        cx.spawn(async move |_, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    engine_for(host_config.engine).fetch_ddl(
                        &host_config.connection_string,
                        &schema,
                        &table,
                    )
                })
                .await;

            let ddl_text = match result {
                Ok(ddl) => ddl,
                Err(err) => format!(" DDL generation ERROR:\n\n{}", err),
            };

            let _ = ddl_viewer_weak.update(cx, |viewer, cx| {
                viewer.update_ddl(ddl_text, cx);
            });
        })
        .detach();
    }

    fn fetch_tables(&mut self, host_id: String, schema: String, cx: &mut Context<Self>) {
        let key = format!("{}|{}", host_id, schema);
        self.loading_tables.insert(key.clone());
        cx.notify();

        if let Some(host) = self.hosts.iter().find(|h| h.id == host_id).cloned() {
            let host_id_clone = host_id.clone();
            let schema_clone = schema.clone();

            cx.spawn(async move |this, cx| {
                let schema_for_query = schema_clone.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        engine_for(host.engine)
                            .list_tables(&host.connection_string, &schema_for_query)
                    })
                    .await;

                let _ = this.update(cx, |panel: &mut Self, cx: &mut Context<Self>| {
                    match result {
                        Ok(tables) => {
                            panel.tables
                                .entry(host_id_clone.clone())
                                .or_default()
                                .insert(schema_clone.clone(), tables);
                        }
                        Err(err) => {
                            panel.status = format!(" {}", err);
                        }
                    }
                    panel.loading_tables.remove(&format!("{}|{}", host_id_clone, schema_clone));
                    cx.notify();
                });
            })
            .detach();
        } else {
            self.loading_tables.remove(&key);
            cx.notify();
        }
    }

    fn delete_host(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.hosts.len() {
            let host_id = self.hosts[index].id.clone();
            self.hosts.remove(index);
            self.expanded_hosts.remove(&host_id);
            self.schemas.remove(&host_id);
            self.tables.remove(&host_id);
            self.expanded_schemas.remove(&host_id);
            self.loading_hosts.remove(&host_id);
            self.loading_tables.retain(|k| !k.starts_with(&format!("{}|", host_id)));
            self.save_hosts(cx);
            self.status = " Connection deleted".to_string();
            cx.notify();
        }
    }

    fn open_terminal(&mut self, host_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else {
            self.status = " Workspace unavailable".to_string();
            cx.notify();
            return;
        };

        let Some(host) = self.hosts.iter().find(|h| h.id == host_id).cloned() else {
            self.status = " Connection not found".to_string();
            cx.notify();
            return;
        };

        let spec = engine_for(host.engine).terminal_command(&host);
        let spawn_task = SpawnInTerminal {
            id: TaskId(spec.task_id),
            full_label: spec.label.clone(),
            label: spec.label,
            command_label: spec.command_label,
            command: Some(spec.command),
            args: spec.args,
            cwd: None,
            env: HashMap::default(),
            use_new_terminal: true,
            allow_concurrent_runs: true,
            reveal: RevealStrategy::Always,
            reveal_target: RevealTarget::Dock,
            hide: HideStrategy::Never,
            shell: Shell::System,
            show_summary: true,
            show_command: true,
            show_rerun: true,
            save: SaveStrategy::None,
        };

        let task_handle = workspace.update(cx, |workspace, cx| {
            let _ = workspace.toggle_panel_focus::<TerminalPanel>(window, cx);

            if let Some(terminal_panel) = workspace.panel::<TerminalPanel>(cx) {
                terminal_panel.update(cx, |terminal_panel, cx| {
                    terminal_panel.add_terminal_task(spawn_task, RevealStrategy::Always, window, cx)
                })
            } else {
                Task::ready(Err(anyhow::anyhow!("TerminalPanel not found")))
            }
        });

        let host_name = host.name;
        cx.spawn(async move |this, cx| {
            let result = task_handle.await;
            let _ = this.update(cx, |panel, cx| {
                match result {
                    Ok(_) => {
                        panel.status = format!(" Opened terminal: {}", host_name);
                    }
                    Err(err) => {
                        panel.status = format!(" Terminal error: {}", err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.status = " Updated".to_string();
        cx.notify();
    }
}

impl Render for DatabaseViewerPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("database-viewer")
            .track_focus(&self.focus_handle)
            .size_full()
            .overflow_y_scroll() // ← вот главный фикс
            .p_3()
            .bg(cx.theme().colors().panel_background)
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(Label::new(" Database Viewer").size(LabelSize::Large))
                    .child(
                        Button::new("refresh", "Refresh")
                            .on_click(cx.listener(|this, _, _window, cx| this.refresh(cx))),
                    ),
            )
            .child(
                Label::new(&self.status)
                    .color(Color::Muted)
                    .size(LabelSize::Small),
            )
            // Список подключений (Tree)
            .child(
                v_flex()
                    .gap_2()
                    .children(self.hosts.iter().enumerate().map(|(index, host)| {
                        let host_id = host.id.clone();
                        let is_expanded = *self.expanded_hosts.get(&host_id).unwrap_or(&false);
                        let schemas = self.schemas.get(&host_id).cloned().unwrap_or_default();

                        v_flex()
                            .child(
                                div()
                                    .id(SharedString::from(format!("host-{}", host_id)))
                                    .flex()
                                    .justify_between()
                                    .items_center()
                                    .px_3()
                                    .py_2()
                                    .rounded_md()
                                    .hover(|s| s.bg(cx.theme().colors().title_bar_background))
                                    .on_click(cx.listener({
                                        let host_id = host_id.clone();
                                        move |this, _, window, cx| {
                                            this.toggle_host(host_id.clone(), window, cx);
                                        }
                                    }))
                                    .child(
                                        h_flex()
                                            .gap_3()
                                            .items_center()
                                            .child(
                                                Icon::new(if is_expanded {
                                                    IconName::ChevronDown
                                                } else {
                                                    IconName::ChevronRight
                                                })
                                                .size(IconSize::Small),
                                            )
                                            .child(
                                                Icon::new(IconName::Server).size(IconSize::Medium),
                                            )
                                            .child(
                                                Label::new(&host.name).weight(FontWeight::MEDIUM),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .child(
                                                IconButton::new(
                                                    SharedString::from(format!("terminal-{}", host_id)),
                                                    IconName::Terminal,
                                                )
                                                .icon_size(IconSize::Small)
                                                .on_click(cx.listener({
                                                    let host_id = host_id.clone();
                                                    move |this, _, window, cx| {
                                                        this.open_terminal(
                                                            host_id.clone(),
                                                            window,
                                                            cx,
                                                        );
                                                    }
                                                })),
                                            )
                                            .child(
                                                IconButton::new(
                                                    format!("delete-{}", index),
                                                    IconName::Trash,
                                                )
                                                .icon_size(IconSize::Small)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.delete_host(index, cx)
                                                })),
                                            ),
                                    ),
                            )
                            // Содержимое (схемы)
                            .when(is_expanded, |this| {
                                this.child(
                                    v_flex()
                                        .pl_8()
                                        .gap_1()
                                        .py_1()
                                        .children(schemas.into_iter().map(|schema| {
                                            let host_key = host_id.clone();
                                            let is_schema_expanded = self
                                                .expanded_schemas
                                                .get(&host_key)
                                                .map_or(false, |set| set.contains(&schema));

                                            let tables_for_schema = self
                                                .tables
                                                .get(&host_key)
                                                .and_then(|m| m.get(&schema))
                                                .cloned()
                                                .unwrap_or_default();

                                            let loading_key = format!("{}|{}", host_key, schema);
                                            let is_loading_table = self.loading_tables.contains(&loading_key);

                                            v_flex()
                                                .child(
                                                    div()
                                                        .id(format!("schema-{}-{}", host_key, schema))
                                                        .flex()
                                                        .justify_between()
                                                        .items_center()
                                                        .px_3()
                                                        .py_1()
                                                        .rounded_md()
                                                        .hover(|s| s.bg(cx.theme().colors().title_bar_background))
                                                        .on_click(cx.listener({
                                                            let host_id = host_id.clone();
                                                            let schema = schema.clone();
                                                            move |this, _, window, cx| {
                                                                this.toggle_schema(host_id.clone(), schema.clone(), window, cx);
                                                            }
                                                        }))
                                                        .child(
                                                            h_flex()
                                                                .gap_3()
                                                                .items_center()
                                                                .child(
                                                                    Icon::new(if is_schema_expanded {
                                                                        IconName::ChevronDown
                                                                    } else {
                                                                        IconName::ChevronRight
                                                                    })
                                                                    .size(IconSize::Small),
                                                                )
                                                                .child(Icon::new(IconName::Folder).size(IconSize::Small))
                                                                .child(Label::new(&schema).size(LabelSize::Small)),
                                                        )
                                                )
                                                // Таблицы под схемой
                                                .when(is_schema_expanded, |this| {
                                                    this.child(
                                                        v_flex()
                                                            .pl_8()
                                                            .gap_1()
                                                            .py_1()
                                                            .child(if is_loading_table {
                                                                Label::new(" Loading tables...")
                                                                    .color(Color::Muted)
                                                                    .into_any_element()
                                                            } else if tables_for_schema.is_empty() {
                                                                Label::new("No tables")
                                                                    .color(Color::Muted)
                                                                    .italic()
                                                                    .into_any_element()
                                                            } else {
                                                                v_flex()
                                                                    .gap_1()
                                                                    .children(tables_for_schema.into_iter().map(|table| {
                                                                        let host_id_clone = host_id.clone();
                                                                        let schema_clone = schema.clone();
                                                                        let table_clone = table.clone();

                                                                        div()
                                                                            .id(format!("table-{}-{}-{}",
                                                                                host_id.replace(|c: char| !c.is_alphanumeric(), "_"),
                                                                                schema,
                                                                                table
                                                                            ))
                                                                            .flex()
                                                                            .justify_between()
                                                                            .items_center()
                                                                            .px_3()
                                                                            .py_1()
                                                                            .rounded_md()
                                                                            .hover(|s| s.bg(cx.theme().colors().title_bar_background))
                                                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                                                this.open_table_data(
                                                                                    host_id_clone.clone(),
                                                                                    schema_clone.clone(),
                                                                                    table_clone.clone(),
                                                                                    window,
                                                                                    cx,
                                                                                );
                                                                            }))
                                                                            .on_mouse_down(
                                                                                MouseButton::Right,
                                                                                cx.listener({
                                                                                    let host_id_clone = host_id.clone();
                                                                                    let schema_clone = schema.clone();
                                                                                    let table_clone = table.clone();
                                                                                    move |this, _event: &MouseDownEvent, window, cx| {
                                                                                        this.open_table_ddl(
                                                                                            host_id_clone.clone(),
                                                                                            schema_clone.clone(),
                                                                                            table_clone.clone(),
                                                                                            window,
                                                                                            cx,
                                                                                        );
                                                                                    }
                                                                                })
                                                                            )
                                                                            .child(
                                                                                h_flex()
                                                                                    .gap_2()
                                                                                    .items_center()
                                                                                    .child(
                                                                                        Icon::new(IconName::Archive)
                                                                                            .size(IconSize::Small),
                                                                                    )
                                                                                    .child(
                                                                                        Label::new(table)
                                                                                            .size(LabelSize::Small)
                                                                                            .color(Color::Muted),
                                                                                    ),
                                                                            )
                                                                    }))
                                                                    .into_any_element()
                                                            })
                                                    )
                                                })
                                        }))
                                )
                            })
                    })),
            )
            // Форма добавления
            .when(self.show_add_form, |this| {
                this.child(
                    v_flex()
                        .p_4()
                        .rounded_md()
                        .border_1()
                        .border_color(cx.theme().colors().border)
                        .gap_3()
                        .child(Label::new("Add new connection").weight(FontWeight::MEDIUM))
                        .child(
                            v_flex()
                                .gap_1()
                                .child(Label::new("Display Name").size(LabelSize::Small))
                                .child(self.new_name_input.as_ref().unwrap().clone()),
                        )
                        .child(
                            v_flex()
                                .gap_1()
                                .child(Label::new("Connection String").size(LabelSize::Small))
                                .child(self.new_conn_str_input.as_ref().unwrap().clone()),
                        )
                        // Кнопки
                        .child(
                            h_flex()
                                .gap_2()
                                .justify_end()
                                .child(Button::new("cancel", "Cancel").on_click(cx.listener(
                                    |this, _, window, cx| this.close_add_form(window, cx),
                                )))
                                .child(
                                    Button::new("save", "Save")
                                        .style(ButtonStyle::Filled)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.add_host(window, cx)
                                        })),
                                ),
                        ),
                )
            })
            .child(
                Button::new(
                    "add-host",
                    if self.show_add_form {
                        "✕ Close"
                    } else {
                        "＋ Add Connection"
                    },
                )
                .style(ButtonStyle::Filled)
                .full_width()
                .on_click(cx.listener(|this, _, window, cx| this.toggle_add_form(window, cx))),
            )
    }
}

// Остальные трейты без изменений
impl Focusable for DatabaseViewerPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<PanelEvent> for DatabaseViewerPanel {}

impl Panel for DatabaseViewerPanel {
    fn persistent_name() -> &'static str {
        "DatabaseViewerPanel"
    }
    fn panel_key() -> &'static str {
        "DatabaseViewerPanel"
    }
    fn position(&self, _w: &Window, _c: &App) -> DockPosition {
        DockPosition::Left
    }
    fn position_is_valid(&self, _p: DockPosition) -> bool {
        true
    }
    fn set_position(&mut self, _p: DockPosition, _w: &mut Window, _c: &mut Context<Self>) {}
    fn default_size(&self, _w: &Window, _c: &App) -> Pixels {
        px(400.)
    }
    fn icon(&self, _w: &Window, _c: &App) -> Option<IconName> {
        Some(IconName::DatabaseZap)
    }
    fn icon_tooltip(&self, _w: &Window, _c: &App) -> Option<&'static str> {
        Some("Database Viewer")
    }
    fn toggle_action(&self) -> Box<dyn Action> {
        Box::new(ToggleDatabaseViewerPanel)
    }
    fn activation_priority(&self) -> u32 {
        750
    }
}

actions!(database_viewer_panel, [ToggleDatabaseViewerPanel]);

// ====================== SQL TABLE DATA VIEW ======================

use workspace::item::TabContentParams;
use gpui::AnyElement;
use gpui::SharedString;

pub struct SqlTableDataView {
    focus_handle: FocusHandle,
    host: HostConfig,
    schema: String,
    table: String,
    full_table_name: String,

    columns: Vec<ColumnInfo>,
    data: Vec<serde_json::Value>,
    total_rows: usize,

    limit: usize,
    offset: usize,
    where_clause: String,
    order_by: String,
    sort_column: Option<String>,
    sort_direction: String,

    loading: bool,
    status: String,

    // UI поля
    limit_input: Option<Entity<InputField>>,
    where_input: Option<Entity<InputField>>,

    order_input: Option<Entity<InputField>>,
    expanded_rows: HashSet<usize>,
}

impl SqlTableDataView {
    pub fn new(
        host: HostConfig,
        schema: String,
        table: String,
        cx: &mut Context<Self>,
    ) -> Self {
        let full_table_name = if schema.is_empty() {
            table.clone()
        } else {
            format!("{}.{}", schema, table)
        };

        let mut this = Self {
            focus_handle: cx.focus_handle(),
            host,
            schema,
            table,
            full_table_name,
            columns: vec![],
            data: vec![],
            total_rows: 0,
            limit: 100,
            offset: 0,
            where_clause: String::new(),
            order_by: String::new(),
            sort_column: None,
            sort_direction: "ASC".to_string(),
            loading: true,
            status: "Loading...".to_string(),

            limit_input: None,
            where_input: None,
            order_input: None,
            expanded_rows: HashSet::new(),
        };

        this.load_data(cx);
        this
    }

    fn ensure_input_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.limit_input.is_none() {
            self.limit_input = Some(cx.new(|cx| InputField::new(window, cx, "100")));
        }
        if self.where_input.is_none() {
            self.where_input = Some(cx.new(|cx| InputField::new(window, cx, "")));
        }
        if self.order_input.is_none() {                                   // ← НОВОЕ
                self.order_input = Some(cx.new(|cx| InputField::new(window, cx, "")));
            }
    }

    fn toggle_row(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.expanded_rows.contains(&index) {
            self.expanded_rows.remove(&index);
        } else {
            self.expanded_rows.insert(index);
        }
        cx.notify();
    }

    fn load_data(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.status = " Loading data...".to_string();
        cx.notify();

        let host = self.host.clone();
        let schema = self.schema.clone();
        let table = self.table.clone();
        let limit = self.limit;
        let offset = self.offset;
        let where_clause = self.where_clause.clone();
        let order_by = self.order_by.clone();
        let sort_column = self.sort_column.clone();
        let sort_direction = self.sort_direction.clone();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let query = TableDataQuery {
                        schema: &schema,
                        table: &table,
                        limit,
                        offset,
                        where_clause: &where_clause,
                        order_by: &order_by,
                        sort_column: sort_column.as_deref(),
                        sort_direction: &sort_direction,
                    };
                    engine_for(host.engine).fetch_table_data(&host.connection_string, &query)
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(res) => {
                        view.columns = res.columns;
                        view.data = res.rows;
                        view.total_rows = res.total_rows;
                        view.status = format!(" Loaded {} rows out of {}", view.data.len(), view.total_rows);
                    }
                    Err(err) => {
                        view.status = format!(" {}", err);
                    }
                }
                view.loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_filters(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = &self.limit_input {
            if let Ok(l) = input.read(cx).text(cx).parse::<usize>() {
                self.limit = l.max(1);
            }
        }
        if let Some(input) = &self.where_input {
            self.where_clause = input.read(cx).text(cx).trim().to_string();
        }
        if let Some(input) = &self.order_input {                       // ← НОВОЕ
            self.order_by = input.read(cx).text(cx).trim().to_string();
        }

        self.offset = 0;
        self.load_data(cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.load_data(cx);
    }

    fn format_cell_value(&self, _column_name: &str, value: &serde_json::Value) -> String {
        if value.is_null() {
            return "NULL".to_string();
        }
        match value {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Number(n) => n.to_string(),
            serde_json::Value::Bool(b) => b.to_string(),
            serde_json::Value::Array(arr) => format!("[{} items]", arr.len()),
            serde_json::Value::Object(_) => "{...}".to_string(),
            _ => value.to_string(),
        }
    }

    fn render_rows_view(&self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_2()
            .children(self.data.iter().enumerate().map(|(i, row)| {
                let row_num = self.offset + i + 1;
                let is_expanded = self.expanded_rows.contains(&i);
                let row_obj = row.as_object();

                v_flex()
                    .child(
                        div()
                            .id(format!("row-{}", i))
                            .flex()
                            .justify_between()
                            .items_center()
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .hover(|s| s.bg(cx.theme().colors().element_hover))
                            .on_click(cx.listener(move |this, _, _window, cx| {
                                this.toggle_row(i, cx);
                            }))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        Icon::new(if is_expanded {
                                            IconName::ChevronDown
                                        } else {
                                            IconName::ChevronRight
                                        })
                                        .size(IconSize::Small),
                                    )
                                    .child(
                                        Label::new(format!("Row {}", row_num))
                                            .weight(FontWeight::MEDIUM),
                                    ),
                            )
                            .child(
                                Label::new(format!("({} fields)", self.columns.len()))
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            )
                    )
                    .when(is_expanded, |this| {
                        this.child(
                            div()
                                .id(format!("row-detail-{}", i))
                                .pl_8()
                                .pr_3()
                                .py_2()
                                .w_full()
                                .bg(cx.theme().colors().element_background)
                                .rounded_md()
                                .border_1()
                                .border_color(cx.theme().colors().border)
                                .child(
                                    v_flex()
                                        .gap_2()
                                        .children(self.columns.iter().map(|col| {
                                            let value = row_obj
                                                .and_then(|o| o.get(&col.name))
                                                .cloned()
                                                .unwrap_or(serde_json::Value::Null);
                                            let display = self.format_cell_value(&col.name, &value);

                                            h_flex()
                                                .gap_3()
                                                .items_start()
                                                .child(
                                                    div()
                                                        .w(px(180.))
                                                        .flex_shrink_0()
                                                        .child(
                                                            Label::new(&col.name)
                                                                .weight(FontWeight::MEDIUM)
                                                                .size(LabelSize::Small)
                                                                .color(Color::Muted),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .id(format!("value-{}-{}", i, col.name))
                                                        .flex_1()
                                                        .min_w_0()
                                                        .overflow_x_hidden()
                                                        .child(
                                                            Label::new(display.clone())
                                                                .size(LabelSize::Small)
                                                        )
                                                )
                                                .child(
                                                    Button::new(format!("copy-field-{}-{}", i, col.name), " ")
                                                        .style(ButtonStyle::Subtle)
                                                        .on_click(move |_, _window, cx| {
                                                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(display.clone()));
                                                        })
                                                )
                                        }))
                                )
                        )
                    })
            }))
    }
}

impl Render for SqlTableDataView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_input_fields(window, cx);

        let limit_input = self.limit_input.as_ref().unwrap().clone();
        let where_input = self.where_input.as_ref().unwrap().clone();
        let order_input = self.order_input.as_ref().unwrap().clone();

        v_flex()
            .id("sql-table-data")
            .track_focus(&self.focus_handle)
            .size_full()
            .p_3()
            .gap_3()
            .bg(cx.theme().colors().panel_background)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(Label::new(format!(" {}", self.full_table_name)).size(LabelSize::Large))
                    .child(
                        Button::new("refresh", "Refresh")
                            .style(ButtonStyle::Filled)
                            .on_click(cx.listener(|this, _, _window, cx| this.refresh(cx))),
                    ),
            )
            .child(Label::new(&self.status).color(Color::Muted).size(LabelSize::Small))

            .child(
                h_flex()
                    .gap_4()
                    .items_end()
                    .child(
                        v_flex()
                            .flex_1()
                            .child(Label::new("Limit").size(LabelSize::Small))
                            .child(limit_input.clone()),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .child(Label::new("Where").size(LabelSize::Small))
                            .child(where_input.clone()),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .child(Label::new("Order by").size(LabelSize::Small))
                            .child(order_input.clone()),
                    )
                    .child(
                        Button::new("apply", "Apply")
                            .style(ButtonStyle::Filled)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.apply_filters(window, cx);
                            })),
                    ),
            )

            // === Список строк с expand ===
            .child(
                div()
                    .id("sql-table-rows-scroll")
                    .flex_1()
                    .overflow_y_scroll()           // ← исправлено
                    .border_1()
                    .border_color(cx.theme().colors().border)
                    .rounded_md()
                    .child(
                        if self.loading {
                            Label::new(" Loading...").into_any_element()
                        } else if self.data.is_empty() {
                            Label::new("No data").italic().into_any_element()
                        } else {
                            self.render_rows_view(window, cx).into_any_element()
                        },
                    ),
            )

            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        Button::new("prev", "← Previous")
                            .disabled(self.offset == 0)
                            .on_click(cx.listener(|this, _, _window, cx| {
                                if this.offset >= this.limit {
                                    this.offset -= this.limit;
                                    this.load_data(cx);
                                }
                            })),
                    )
                    .child(
                        Label::new(format!(
                            "Rows {}-{} out of {}",
                            self.offset + 1,
                            (self.offset + self.limit).min(self.total_rows),
                            self.total_rows
                        ))
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                    )
                    .child(
                        Button::new("next", "Next →")
                            .disabled(self.offset + self.limit >= self.total_rows)
                            .on_click(cx.listener(|this, _, _window, cx| {
                                this.offset += this.limit;
                                this.load_data(cx);
                            })),
                    ),
            )
    }
}

impl Focusable for SqlTableDataView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<()> for SqlTableDataView {}

impl workspace::Item for SqlTableDataView {
    type Event = ();

    fn tab_content(&self, _params: TabContentParams, _window: &Window, _cx: &App) -> AnyElement {
        Label::new(self.full_table_name.clone()).into_any_element()
    }

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        SharedString::from(self.full_table_name.clone())
    }

    fn telemetry_event_text(&self) -> Option<&'static str> {
        Some("sql_table_data_view")
    }
}

// ====================== ПРОСТОЙ DDL VIEW (без лишних зависимостей) ======================

pub struct DdlViewer {
    focus_handle: FocusHandle,
    title: String,
    ddl_text: String,
}

impl DdlViewer {
    pub fn new(title: String, ddl_text: String, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            title,
            ddl_text,
        }
    }

    pub fn update_ddl(&mut self, ddl_text: String, cx: &mut Context<Self>) {
            self.ddl_text = ddl_text;
            cx.notify();
        }
}

impl Render for DdlViewer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("ddl-viewer")
            .track_focus(&self.focus_handle)
            .size_full()
            .p_4()
            .bg(cx.theme().colors().panel_background)
            .child(
                // Заголовок + кнопка Копировать
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        Label::new(&self.title)
                            .size(LabelSize::Large)
                            .weight(FontWeight::MEDIUM),
                    )
                    .child(
                        Button::new("copy-ddl", " Copy")
                            .style(ButtonStyle::Filled)
                            .on_click(cx.listener(|this, _, _window, cx| {
                                // Копируем текст в буфер обмена
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(this.ddl_text.clone()));
                            })),
                    ),
            )
            .child(
                div()
                    .id("ddl-content")
                    .flex_1()
                    .overflow_y_scroll()
                    .overflow_x_scroll()
                    .border_1()
                    .border_color(cx.theme().colors().border)
                    .rounded_md()
                    .p_4()
                    .bg(cx.theme().colors().editor_background)
                    .font_family("monospace")
                    .cursor_text()
                    .child(
                        Label::new(&self.ddl_text)
                            .size(LabelSize::Small)
                    )
            )
    }
}

impl Focusable for DdlViewer {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<()> for DdlViewer {}

impl workspace::Item for DdlViewer {
    type Event = ();

    fn tab_content(&self, _params: TabContentParams, _window: &Window, _cx: &App) -> AnyElement {
        Label::new(self.title.clone()).into_any_element()
    }

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        SharedString::from(self.title.clone())
    }
}

pub fn init(cx: &mut App) {
    println!("DatabaseViewerPanel — ready!");

    if !cx.has_global::<DatabaseViewerHosts>() {
        cx.set_global(DatabaseViewerHosts { hosts: vec![] });
    }

    cx.observe_new(|workspace: &mut Workspace, mut window, cx| {
        workspace.register_action(
            |workspace: &mut Workspace, _action: &ToggleDatabaseViewerPanel, window, cx| {
                workspace.toggle_panel_focus::<DatabaseViewerPanel>(window, cx);
            },
        );

        let workspace_entity = cx.entity();
        let panel = cx.new(|cx| DatabaseViewerPanel::new(cx, workspace_entity.clone()));
        workspace.add_panel(panel, window.as_mut().unwrap(), cx);
    })
    .detach();
}
