//! Store：设置与对话在内存里的权威副本；启动时把它们从磁盘读进来。

use std::cell::Cell;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};

use super::*;

/// 启动时读入的单个对话文件的大小上限：消息条数可配置，关闭限制后记录可能很长，
/// 但正常的记录远到不了；超大的文件（损坏、被替换）整个读进内存再解析会拖慢启动甚至耗尽内存，直接跳过
pub(super) const MAX_CONV_FILE_BYTES: u64 = 256 << 20;
/// 启动时读对话文件最多用几个线程、每个线程至少分到多少个文件（文件少时不值得开线程）
pub(super) const MAX_LOAD_THREADS: usize = 8;
pub(super) const LOAD_FILES_PER_THREAD: usize = 8;

/// 读设置。文件存在却解析不了时把它改名留底再用默认值：否则下一次保存会用空设置覆盖掉它，
/// 用户的 API Key 就此丢失（例如手动编辑时多了一个逗号）
pub(super) fn load_settings(path: Option<&Path>) -> Settings {
    let Some(path) = path else { return Settings::default();
    };
    let set_aside = |why: String| {
        let backup = path.with_extension("json.corrupt");
        eprintln!("[store] 设置文件{why}，已另存为 {}", backup.display());
        let _ = std::fs::rename(path, &backup);
        Settings::default()
    };
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Settings::default(),
        // 暂时读不了（权限、磁盘出错）同样不能让下一次保存把它盖掉
        Err(e) => return set_aside(format!("无法读取（{e}）")),
    };
    match serde_json::from_slice::<Settings>(&bytes) {
        Ok(s) => Settings { page: s.page.loaded(), ..s },
        Err(e) => set_aside(format!("无法解析（{e}）")),
    }
}

/// 读一个对话文件。读不了的跳过
pub(super) fn load_conversation(id: u64, path: &Path) -> Option<Conversation> {
    let parsed = std::fs::read(path).ok().and_then(|b| serde_json::from_slice::<Conversation>(&b).ok());
    let Some(mut c) = parsed else {
        eprintln!("[store] 跳过无法解析的对话文件 {}", path.display());
        return None;
    };
    c.id = id;
    c.title = title_from(&c.messages);
    Some(c)
}

/// 读入对话目录里的每个 `<id>.json`。启动时 UI 线程在这里等着：积攒的对话多了（几十 MB 起）光解析 JSON 就占启动时间的一大截，
/// 文件多的时候几个线程轮流领取
pub(super) fn load_conversations(dir: &Path) -> HashMap<u64, Arc<Conversation>> {
    let Ok(rd) = std::fs::read_dir(dir) else { return HashMap::new();
    };
    let mut files = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        // 保存与删除都按 `<id>.json` 找文件，id 以文件名为准。文件名不是 id 的（手动复制成 `copy of 42.json`）
        // 不读：按内容里的 id 读进来会顶掉同 id 的另一个，删除时又找不到这个文件，重启后它再冒出来
        let Some(id) = file_id(&path) else {
            eprintln!("[store] 跳过文件名不是对话 id 的 {}", path.display());
            continue;
        };
        // 按路径取元数据（跟随符号链接）：DirEntry::metadata 看的是链接本身，指向大文件或
        // /dev/zero 的链接会绕过大小上限；FIFO 等不是普通文件的，读它会一直阻塞启动
        match std::fs::metadata(&path) {
            Ok(m) if m.is_file() && m.len() <= MAX_CONV_FILE_BYTES => files.push((id, path)),
            Ok(m) if m.is_file() => eprintln!("[store] 跳过过大的对话文件 {}", path.display()),
            _ => eprintln!("[store] 跳过不是普通文件的 {}", path.display()),
        }
    }
    let next = AtomicUsize::new(0);
    let work = || {
        let mut out = HashMap::new();
        while let Some((id, path)) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
            if let Some(c) = load_conversation(*id, path) {
                out.insert(*id, Arc::new(c));
            }
        }
        out
    };
    let extra = std::thread::available_parallelism().map_or(1, |n| n.get()).min(MAX_LOAD_THREADS).min(files.len() / LOAD_FILES_PER_THREAD + 1) - 1;
    std::thread::scope(|s| {
        // 线程开不出来也没关系：剩下的文件都由这里领走
        let workers: Vec<_> = (0..extra).filter_map(|_| std::thread::Builder::new().name("silky_load".into()).spawn_scoped(s, work).ok()).collect();
        let mut all = work();
        for w in workers {
            all.extend(w.join().unwrap_or_default());
        }
        all
    })
}

pub(crate) struct Store {
    pub(crate) settings: Settings,
    conversations: HashMap<u64, Arc<Conversation>>,
    /// 回收站：对话记录里删掉的先放这里（文件照旧留着，标上放进来的时刻），设置的回收站里才彻底删掉
    trash: HashMap<u64, Arc<Conversation>>,
    /// 按更新时间倒序的 id，供历史列表直接遍历：选了项目时只有这个项目的对话
    order: Vec<u64>,
    /// 历史列表只看这个项目；0 为所有对话
    scope: u64,
    /// id → 它在 order 里的位置。历史抽屉开着时每帧都要按 id 找行（高亮、拖动删除），
    /// 原实现每次都从头线性扫一遍 order（每步还要查一次哈希表）
    rank: HashMap<u64, usize>,
    settings_path: Option<PathBuf>,
    settings_staged: Cell<bool>,
    conv_dir: Option<PathBuf>,
    /// 历史列表的搜索词（小写）：标题或内容里有它的才列出来；空为不筛
    filter: String,
    disk: Disk,
    last_id: u64,
}

/// 排序键：越小越靠前（按更新时间倒序，同一毫秒的按 id 倒序）
pub(super) fn order_key(c: &Conversation) -> (Reverse<u64>, Reverse<u64>) {
    (Reverse(c.updated), Reverse(c.id))
}

/// 标题、名字或某条消息里有 needle（已转小写）
pub(super) fn conv_matches(c: &Conversation, needle: &str) -> bool {
    let has = |t: &str| t.to_lowercase().contains(needle);
    has(&c.title) || has(&c.mark.name) || c.messages.iter().any(|m| has(&m.text))
}

/// 内容里第一处 needle 前后的一小段，压成一行
pub(super) fn snippet_of(c: &Conversation, needle: &str) -> Option<String> {
    const AROUND: usize = 14;
    for m in &c.messages {
        let low = m.text.to_lowercase();
        let Some(at) = low.find(needle) else { continue };
        // 小写以后字节位置可能变：按字符数对回原文
        let start_chars = low[..at].chars().count();
        let chars: Vec<char> = m.text.chars().collect();
        let from = start_chars.saturating_sub(AROUND);
        let to = (start_chars + needle.chars().count() + AROUND).min(chars.len());
        let mut out: String = chars[from..to].iter().map(|&ch| if ch.is_control() { ' ' } else { ch }).collect();
        out = out.split_whitespace().collect::<Vec<_>>().join(" ");
        if from > 0 {
            out.insert(0, '…');
        }
        if to < chars.len() {
            out.push('…');
        }
        return Some(out);
    }
    None
}

impl Store {
    pub(crate) fn load() -> Self {
        // 移动端没有约定的配置目录时只在内存中保存
        let settings_path = app_config_dir().map(|d| d.join("settings.json"));
        let conv_dir = app_data_dir().map(|d| d.join("conversations"));
        let mut s = Self {
            settings: Settings::default(),
            last_id: 0,
            conversations: HashMap::new(),
            trash: HashMap::new(),
            order: Vec::new(),
            scope: 0,
            rank: HashMap::new(),
            settings_path,
            settings_staged: Cell::new(false),
            conv_dir,
            filter: String::new(),
            disk: Disk::spawn(),
        };
        s.read_all();
        s
    }

    /// 全新安装时创建一次入门对话，删除后不会重新生成。
    pub(crate) fn create_welcome(&mut self) -> Option<u64> {
        if self.settings_path.as_ref().is_some_and(|p| p.exists())
            || self.conv_dir.as_ref().is_none_or(|p| p.exists())
            || !self.conversations.is_empty()
        {
            return None;
        }
        let (question, answer) = match crate::i18n::lang() {
            crate::i18n::Lang::Zh => ("如何连接 API 开始聊天？", "欢迎使用 Silky！这是一段离线示例，帮助你连接自己的模型服务。\n\n1. 在模型服务商处创建 API Key，并查看服务商提供的 API 地址和可用模型。\n2. 打开右上角的设置，在「连接」中填写 API 地址和 API Key。地址可使用服务商的根地址或带 /v1 的地址。\n3. 等待模型列表加载，然后选择要使用的模型。若连接失败，请检查地址、Key、网络及服务商账户状态。\n4. 关闭设置，在输入框发送一条消息，开始对话。\n\nAPI Key 是你的凭据，请妥善保管。你可以新建对话，也可以在这里继续聊天。"),
            crate::i18n::Lang::En => ("How do I connect an API to start chatting?", "Welcome to Silky! This offline example will help you connect your model provider.\n\n1. Create an API key with your provider and find its API address and available models.\n2. Open Settings in the upper right and enter the API address and key under Connection. You can use the provider's root address or one ending in /v1.\n3. Wait for the model list and select a model. If the connection fails, check the address, key, network and provider account.\n4. Close Settings and send a message to start chatting.\n\nKeep your API key private. You can start a new conversation or continue here."),
        };
        let messages = [(StoredRole::User, question), (StoredRole::Assistant, answer)]
            .into_iter()
            .map(|(role, text)| StoredMsg {
                role,
                text: text.into(),
                speaker: 0,
                heard: None,
                hidden: Vec::new(),
                timers: Vec::new(),
                attachments: Vec::new(),
                sources: Vec::new(),
                calls: Vec::new(),
                took: Default::default(),
                ghost: false,
            })
            .collect();
        self.import_conversation(messages, 0)
    }

    /// 从磁盘重新读设置与对话（启动时；从备份还原之后）
    pub(crate) fn read_all(&mut self) {
        self.settings = load_settings(self.settings_path.as_deref());
        self.settings_staged.set(false);
        let mut all = self.conv_dir.as_deref().map(load_conversations).unwrap_or_default();
        self.trash = all.extract_if(|_, c| c.mark.trashed != 0).collect();
        self.conversations = all;
        self.last_id = self.conversations.keys().chain(self.trash.keys()).copied().max().unwrap_or(0).max(self.last_id);
        self.disk.send(DiskJob::SettingsLoaded(Box::new(self.settings.clone())));
        crate::i18n::apply(self.settings.language);
        crate::text::regex_script::apply(&self.settings);
        crate::text::markdown::set_think_tag(&self.settings.think_tag);
        self.scope = self.settings.project(self.settings.current_project).map_or(0, |p| p.id);
        self.resort();
    }

    /// 整体排序（启动时）
    fn resort(&mut self) {
        let mut order: Vec<u64> = self.conversations.values().filter(|c| self.in_scope(c)).map(|c| c.id).collect();
        order.sort_by_cached_key(|id| order_key(&self.conversations[id]));
        self.order = order;
        self.rank.clear();
        self.rerank(0..self.order.len());
    }

    fn in_scope(&self, c: &Conversation) -> bool {
        (self.scope == 0 || c.meta.project == self.scope) && (self.filter.is_empty() || conv_matches(c, &self.filter))
    }

    /// 历史列表按这个词筛（标题与内容，不分大小写）；空为不筛
    pub(crate) fn set_filter(&mut self, text: &str) {
        let f = text.trim().to_lowercase();
        if f != self.filter {
            self.filter = f;
            self.resort();
        }
    }

    pub(crate) fn filter(&self) -> &str {
        &self.filter
    }

    /// 搜索时，内容里搜到的那一小段（标题里就有的不用）
    pub(crate) fn snippet(&self, c: &Conversation) -> Option<String> {
        if self.filter.is_empty() || c.shown_title().to_lowercase().contains(&self.filter) {
            return None;
        }
        snippet_of(c, &self.filter)
    }


    /// 某个对话的标题：用量统计里按对话列时用
    pub(crate) fn any_title(&self, id: u64) -> Option<silky_flat::Str> {
        self.conversations.get(&id).map(|c| c.shown_title())
    }

    /// 换一个项目看：历史列表只留这个项目的对话
    pub(crate) fn set_scope(&mut self, project: u64) {
        if self.scope != project {
            self.scope = project;
            self.resort();
        }
    }

    pub(crate) fn scope(&self) -> u64 {
        self.scope
    }

    /// 这个项目里的对话数
    pub(crate) fn project_len(&self, project: u64) -> usize {
        self.conversations.values().filter(|c| c.meta.project == project).count()
    }

    /// 同项目其他对话的 (标题, 总结)，新的在前
    pub(crate) fn project_briefs(&self, project: u64, except: Option<u64>) -> Vec<(String, String)> {
        if project == 0 {
            return Vec::new();
        }
        let mut hits: Vec<&Conversation> = self
            .conversations
            .values()
            .map(|c| &**c)
            .filter(|c| c.meta.project == project && Some(c.id) != except && c.meta.summary.as_ref().is_some_and(|s| !s.text.is_empty()))
            .collect();
        hits.sort_by_key(|c| order_key(c));
        hits.iter().filter_map(|c| Some((c.title.clone(), c.meta.summary.as_ref()?.text.clone()))).collect()
    }

    /// 项目删掉了：它的对话变回不属于任何项目，对话本身留着
    pub(crate) fn drop_project(&mut self, project: u64) {
        let ids: Vec<u64> = self.conversations.values().filter(|c| c.meta.project == project).map(|c| c.id).collect();
        for id in ids {
            self.update_meta(id, |m| m.project = 0);
        }
        if self.scope == project {
            self.set_scope(0);
        }
    }

    /// 改一个对话的所属与总结（不改更新时间，列表顺序不变）
    pub(crate) fn update_meta(&mut self, id: u64, f: impl FnOnce(&mut ConvMeta)) {
        let Some(c) = self.conversations.get(&id) else { return;
        };
        let mut next = (**c).clone();
        f(&mut next.meta);
        if next.meta == c.meta {
            return;
        }
        let c = Arc::new(next);
        if let Some(dir) = &self.conv_dir {
            self.disk.send(DiskJob::Save(dir.join(format!("{id}.json")), c.clone()));
        }
        self.conversations.insert(id, c);
        self.resort();
    }

    /// 给对话改名（不改更新时间，列表顺序不变）。空的、或与按第一条消息自动取的一样时，恢复自动取名
    pub(crate) fn rename(&mut self, id: u64, name: &str) {
        let Some(c) = self.conversations.get(&id) else { return;
        };
        let name = crate::util::sanitize_text(name, true).split_whitespace().collect::<Vec<_>>().join(" ");
        let name = if name == c.title || (c.title == super::conv::UNTITLED && name == crate::i18n::tr(super::conv::UNTITLED)) { String::new() } else { name };
        if name == c.mark.name {
            return;
        }
        let mut next = (**c).clone();
        next.mark.name = name;
        let c = Arc::new(next);
        if let Some(dir) = &self.conv_dir {
            self.disk.send(DiskJob::Save(dir.join(format!("{id}.json")), c.clone()));
        }
        self.conversations.insert(id, c);
        self.resort();
    }

    /// order 里 r 这一段的位置变了：同步 rank
    fn rerank(&mut self, r: Range<usize>) {
        for (i, &id) in self.order[r.clone()].iter().enumerate() {
            self.rank.insert(id, r.start + i);
        }
    }

    /// 一个对话刚加入或更新时间变了：只把它挪到该在的位置，其余对话的相对顺序不变，
    /// 只有挪过的那一段要更新 rank。原实现每次保存都把全部对话重新排序一遍；
    /// 保存的多半是本来就排在最前面的当前对话，此时什么都不用挪
    fn reposition(&mut self, id: u64) {
        let Some(k) = self.conversations.get(&id).map(|c| order_key(c)) else { return;
        };
        if !self.conversations.get(&id).is_some_and(|c| self.in_scope(c)) {
            return;
        }
        let convs = &self.conversations;
        // 除它之外 order 是有序的：在它前后两段里各自二分，找出该插入的位置
        let before = |o: &u64| convs.get(o).is_some_and(|c| order_key(c) < k);
        let moved = match self.rank.get(&id).copied() {
            None => {
                let at = self.order.partition_point(before);
                self.order.insert(at, id);
                at..self.order.len()
            }
            Some(old) => {
                let up = self.order[..old].partition_point(before);
                if up < old {
                    self.order[up..=old].rotate_right(1);
                    up..old + 1
                } else {
                    let down = self.order[old + 1..].partition_point(before);
                    self.order[old..=old + down].rotate_left(1);
                    old..old + down + 1
                }
            }
        };
        self.rerank(moved);
    }

    pub(crate) fn update_settings(&mut self, f: impl FnOnce(&mut Settings)) -> bool {
        let before = self.settings.clone();
        f(&mut self.settings);
        self.settings.mirror_profile();
        self.settings.mirror_persona();
        if self.settings == before {
            return false;
        }
        crate::i18n::apply(self.settings.language);
        if self.settings.think_tag != before.think_tag {
            crate::text::markdown::set_think_tag(&self.settings.think_tag);
        }
        if self.settings.regex != before.regex || self.settings.current_character != before.current_character || self.settings.profile != before.profile {
            crate::text::regex_script::apply(&self.settings);
        }
        self.send_settings();
        true
    }

    /// 只改设置中与语言、正则、API 配置等联动无关的一节，并排队保存。
    pub(crate) fn update_section<T: Clone + PartialEq>(
        &mut self,
        section: impl FnOnce(&mut Settings) -> &mut T,
        f: impl FnOnce(&mut T),
    ) -> bool {
        if !self.change_section(section, f) {
            return false;
        }
        self.send_settings();
        true
    }

    /// 拖动时立即更新预览。首次有待保存的改动时返回 true，由界面安排一次延时保存。
    pub(crate) fn stage_section<T: Clone + PartialEq>(
        &mut self,
        section: impl FnOnce(&mut Settings) -> &mut T,
        f: impl FnOnce(&mut T),
    ) -> bool {
        self.change_section(section, f) && self.settings_path.is_some() && !self.settings_staged.replace(true)
    }

    fn change_section<T: Clone + PartialEq>(
        &mut self,
        section: impl FnOnce(&mut Settings) -> &mut T,
        f: impl FnOnce(&mut T),
    ) -> bool {
        let part = section(&mut self.settings);
        let before = part.clone();
        f(part);
        *part != before
    }

    pub(crate) fn save_staged_settings(&self) {
        if self.settings_staged.get() {
            self.send_settings();
        }
    }

    fn send_settings(&self) {
        self.settings_staged.set(false);
        if let Some(path) = &self.settings_path {
            self.disk.send(DiskJob::Settings(path.clone(), Box::new(self.settings.clone())));
        }
    }

    /// 单调递增、以毫秒时间戳为基的 id：同一毫秒内连开多个对话也不会撞。
    /// id 来自文件名，可能是任意值：已到 u64::MAX 时不能再 +1（调试构建会溢出 panic），另找一个没被占用的
    pub(crate) fn next_id(&mut self) -> u64 {
        let mut id = now_ms().max(self.last_id.saturating_add(1));
        while self.conversations.contains_key(&id) || self.trash.contains_key(&id) {
            id = id.wrapping_add(1);
        }
        self.last_id = self.last_id.max(id);
        id
    }

    /// 设置里各种条目（项目、角色、世界树节点……）的 id
    pub(crate) fn next_item_id(&mut self) -> u64 {
        self.last_id = now_ms().max(self.last_id.saturating_add(1));
        self.last_id
    }

    /// 列表里第 r 段的对话及其行号
    pub(crate) fn rows(&self, r: Range<usize>) -> impl Iterator<Item = (usize, &Conversation)> {
        let r = r.start.min(self.order.len())..r.end.min(self.order.len());
        r.clone().zip(&self.order[r]).filter_map(|(i, id)| Some((i, &**self.conversations.get(id)?)))
    }

    /// 列表里的第 i 个对话
    pub(crate) fn nth(&self, i: usize) -> Option<&Conversation> {
        self.order.get(i).and_then(|id| self.conversations.get(id)).map(|c| &**c)
    }

    /// 对话在列表里的行号
    pub(crate) fn position(&self, id: u64) -> Option<usize> {
        self.rank.get(&id).copied()
    }

    pub(crate) fn get(&self, id: u64) -> Option<&Conversation> {
        self.conversations.get(&id).map(|c| &**c)
    }

    pub(crate) fn len(&self) -> usize {
        self.order.len()
    }

    /// 和这个角色的对话（不分项目），最近更新的在前：(id, 标题, 更新时间, 消息数)
    pub(crate) fn character_convs(&self, character: u64) -> Vec<(u64, String, u64, usize)> {
        let mut v: Vec<_> = self
            .conversations
            .values()
            .filter(|c| c.meta.character == character)
            .map(|c| (c.id, c.shown_title().to_string(), c.updated, c.messages.len()))
            .collect();
        v.sort_by(|a, b| b.2.cmp(&a.2).then(b.0.cmp(&a.0)));
        v
    }

    /// 导入一段聊天记录，记在这个角色名下（不属于任何项目），返回新对话的 id
    pub(crate) fn import_conversation(&mut self, messages: Vec<StoredMsg>, character: u64) -> Option<u64> {
        if messages.is_empty() {
            return None;
        }
        let id = self.next_id();
        self.save(id, messages, "", ConvMeta { project: 0, character, group: 0, summary: None, ..ConvMeta::default() });
        Some(id)
    }

    /// 写入一个对话的最新快照。空对话不保存（同时删掉可能存在的旧文件）
    pub(crate) fn save(&mut self, id: u64, messages: Vec<StoredMsg>, model: &str, meta: ConvMeta) {
        // 已经放进回收站的不再写：聊天页晚到的一次落盘不能把它从回收站里拉回来
        if self.trash.contains_key(&id) {
            return;
        }
        if messages.is_empty() {
            self.delete(id);
            return;
        }
        let now = now_ms();
        let title = title_from(&messages);
        let (created, old_model) = match self.conversations.get(&id) {
            // 先比便宜的；原文没变的消息与上次共用同一份（见 view 的 stored），逐条比只比到指针
            Some(c) if c.title == title && c.meta == meta && c.messages == messages => return,
            Some(c) => (c.created, c.model.as_str()),
            None => (now, ""),
        };
        let model = if model.is_empty() { old_model } else { model }.to_owned();
        let mark = self.conversations.get(&id).map(|c| c.mark.clone()).unwrap_or_default();
        let c = Arc::new(Conversation { id, title, created, updated: now, model, messages, meta, mark });
        if let Some(dir) = &self.conv_dir {
            self.disk.send(DiskJob::Save(dir.join(format!("{id}.json")), c.clone()));
        }
        self.conversations.insert(id, c);
        self.reposition(id);
    }

    /// 这些附件所在的消息没了：一起删掉文件。对话分支共用同一份文件，别的对话还用着的留下。
    /// 路径来自对话文件，只删附件目录里的
    pub(crate) fn release_attachments(&mut self, atts: &[Attachment]) {
        if atts.iter().all(|a| a.path.is_empty()) {
            return;
        }
        let Some(dir) = attach_dir() else { return };
        // 别的对话还用着的文件先一遍收齐：逐个附件各扫一遍所有对话的所有附件是平方级的，删一个带几十张图的对话要扫几千万次
        // 回收站里的也算用着：还能恢复
        let used: HashSet<&str> = self.conversations.values().chain(self.trash.values()).flat_map(|c| c.messages.iter().flat_map(|m| &m.attachments)).map(|o| o.path.as_str()).collect();
        for a in atts {
            // 只删附件目录里的：Path::starts_with 按路径分量比，“附件目录/../别处”也算以它开头，带 .. 的不删
            let p = Path::new(&a.path);
            let inside = p.starts_with(&dir) && !p.components().any(|c| matches!(c, std::path::Component::ParentDir));
            if inside && !a.path.is_empty() && !used.contains(a.path.as_str()) {
                self.disk.send(DiskJob::Remove(PathBuf::from(&a.path)));
            }
        }
    }

    /// 退出前等待排队中的写盘完成（最多 timeout）。界面运行时退出时不会逐个释放实体，
    /// 不等的话刚收到的回复可能还没写进文件进程就结束了
    pub(crate) fn flush(&self, timeout: std::time::Duration) -> bool {
        self.save_staged_settings();
        let (tx, rx) = mpsc::channel();
        self.disk.send(DiskJob::Flush(tx));
        rx.recv_timeout(timeout).unwrap_or(false)
    }

    /// 攒着的写盘马上开始（写盘线程平时会攒一会儿，见 disk.rs 的 gather），不等它写完
    pub(crate) fn write_now(&self) {
        self.save_staged_settings();
        let (tx, _) = mpsc::channel();
        self.disk.send(DiskJob::Flush(tx));
    }

    /// 放进回收站：从对话记录里拿掉，文件留着、标上放进来的时刻
    pub(crate) fn trash(&mut self, id: u64) {
        let Some(c) = self.conversations.remove(&id) else { return;
        };
        let mut next = (*c).clone();
        next.mark.trashed = now_ms().max(1);
        let c = Arc::new(next);
        if let Some(dir) = &self.conv_dir {
            self.disk.send(DiskJob::Save(dir.join(format!("{id}.json")), c.clone()));
        }
        self.trash.insert(id, c);
        self.unlist(id);
    }

    /// 从回收站放回对话记录（按原来的更新时间排回原处）
    pub(crate) fn restore(&mut self, id: u64) {
        let Some(c) = self.trash.remove(&id) else { return;
        };
        let mut next = (*c).clone();
        next.mark.trashed = 0;
        let c = Arc::new(next);
        if let Some(dir) = &self.conv_dir {
            self.disk.send(DiskJob::Save(dir.join(format!("{id}.json")), c.clone()));
        }
        self.conversations.insert(id, c);
        self.reposition(id);
    }

    /// 回收站里的对话，最近放进来的在前
    pub(crate) fn trashed(&self) -> Vec<&Conversation> {
        let mut out: Vec<&Conversation> = self.trash.values().map(|c| &**c).collect();
        out.sort_by_key(|c| (Reverse(c.mark.trashed), Reverse(c.id)));
        out
    }

    pub(crate) fn trash_len(&self) -> usize {
        self.trash.len()
    }

    /// 彻底删掉回收站里的一个对话：文件与只有它用着的附件一起删
    pub(crate) fn purge(&mut self, id: u64) {
        if let Some(gone) = self.trash.remove(&id) {
            self.erase(&gone);
        }
    }

    /// 清空回收站
    pub(crate) fn purge_all(&mut self) {
        for gone in std::mem::take(&mut self.trash).into_values() {
            self.erase(&gone);
        }
    }

    fn erase(&mut self, gone: &Conversation) {
        let atts: Vec<Attachment> = gone.messages.iter().flat_map(|m| &m.attachments).cloned().collect();
        self.release_attachments(&atts);
        if let Some(dir) = &self.conv_dir {
            self.disk.send(DiskJob::Remove(dir.join(format!("{}.json", gone.id))));
        }
    }

    /// 对话记录里拿掉一项：不影响其余的相对顺序，不必重排，只有它后面的行号前移一位
    fn unlist(&mut self, id: u64) {
        if let Some(at) = self.rank.remove(&id) {
            self.order.remove(at);
            self.rerank(at..self.order.len());
        }
    }

    /// 直接删掉，不进回收站（空对话）
    pub(crate) fn delete(&mut self, id: u64) {
        let Some(gone) = self.conversations.remove(&id) else { return;
        };
        self.erase(&gone);
        self.unlist(id);
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        self.save_staged_settings();
        // 关闭通道，写盘线程处理完剩余请求后退出
        self.disk.tx = None;
    }
}

#[cfg(test)]
impl Store {
    /// 只在内存里的，装着这些对话
    pub(crate) fn blank(conversations: Vec<Conversation>) -> Self {
        let mut s = Self {
            settings: Settings::default(),
            last_id: conversations.iter().map(|c| c.id).max().unwrap_or(0),
            conversations: conversations.into_iter().map(|c| (c.id, Arc::new(c))).collect(),
            trash: HashMap::new(),
            order: Vec::new(),
            scope: 0,
            rank: HashMap::new(),
            settings_path: None,
            settings_staged: Cell::new(false),
            conv_dir: None,
            filter: String::new(),
            disk: Disk::spawn(),
        };
        s.resort();
        s
    }
}

#[cfg(test)]
#[path = "live_feature_test.rs"]
mod feature_tests;

#[cfg(test)]
#[path = "live_test.rs"]
mod tests;
