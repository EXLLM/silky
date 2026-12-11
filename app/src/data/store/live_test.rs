//! 设置与对话的读写、迁移、合并测试。

use std::collections::VecDeque;

use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;

use super::*;

fn msg(role: StoredRole, text: &str) -> StoredMsg {
        StoredMsg { role, text: text.into(), speaker: 0, heard: None, hidden: Vec::new(), timers: Vec::new(), attachments: Vec::new(), sources: Vec::new(), calls: Vec::new(), took: Default::default(), ghost: false }
    }

    #[test]
    fn removed_sky_scene_falls_back_to_off() {
        assert_eq!(serde_json::from_str::<SkyScene>("\"sunrise\"").unwrap(), SkyScene::Off);
        assert_eq!(serde_json::from_str::<SkyScene>("\"rain\"").unwrap(), SkyScene::Rain);
        assert_eq!(serde_json::from_str::<SkyScene>("\"forest\"").unwrap(), SkyScene::Forest);
        // 并进晴天、日落、星空的那几幕
        assert_eq!(serde_json::from_str::<SkyScene>("\"high_halo\"").unwrap(), SkyScene::Clear);
        assert_eq!(serde_json::from_str::<SkyScene>("\"pillar\"").unwrap(), SkyScene::Sunset);
        assert_eq!(serde_json::from_str::<SkyScene>("\"rainbow\"").unwrap(), SkyScene::AfterRain);
        assert_eq!(serde_json::from_str::<SkyScene>("\"twilight\"").unwrap(), SkyScene::Dusk);
        assert_eq!(serde_json::from_str::<SkyScene>("\"noctilucent\"").unwrap(), SkyScene::Stars);
    }

    #[test]
    fn title_uses_first_user_line() {
        let m = [msg(StoredRole::Assistant, "hi"), msg(StoredRole::User, "  你好\n  世界  ")];
        assert_eq!(title_from(&m), "你好 世界");
        let long = "字".repeat(40);
        let t = title_from(&[msg(StoredRole::User, &long)]);
        assert_eq!(t.chars().count(), TITLE_CHARS + 1);
        assert!(t.ends_with('…'));
        assert_eq!(title_from(&[]), "新对话");
    }

    #[test]
    fn save_orders_by_update_and_skips_empty() {
        let mut s = Store {
            settings: Settings::default(),
            conversations: HashMap::new(),
            trash: HashMap::new(),
            order: Vec::new(),
            scope: 0,
            settings_path: None,
            settings_staged: Cell::new(false),
            conv_dir: None,
            filter: String::new(),
            rank: HashMap::new(),
            disk: Disk { tx: None },
            last_id: 0,
        };
        let a = s.next_id();
        let b = s.next_id();
        assert!(b > a);
        s.save(a, vec![msg(StoredRole::User, "a")], "m", ConvMeta::default());
        s.save(b, vec![msg(StoredRole::User, "b")], "m", ConvMeta::default());
        Arc::make_mut(s.conversations.get_mut(&b).unwrap()).updated = 0;
        s.resort();
        assert_eq!(s.rows(0..s.len()).map(|(_, c)| c.id).collect::<Vec<_>>(), [a, b]);
        s.save(a, Vec::new(), "", ConvMeta::default());
        assert_eq!(s.len(), 1);
        assert!(s.get(a).is_none());
    }

    #[test]
    fn incremental_order_matches_full_sort() {
        let mut s = Store {
            settings: Settings::default(),
            conversations: HashMap::new(),
            trash: HashMap::new(),
            order: Vec::new(),
            scope: 0,
            rank: HashMap::new(),
            settings_path: None,
            settings_staged: Cell::new(false),
            conv_dir: None,
            filter: String::new(),
            disk: Disk { tx: None },
            last_id: 0,
        };
        // 可复现的伪随机序列（PCG 的 LCG 部分）
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut rnd = |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        for step in 0..3000 {
            let id = rnd(40) + 1;
            if rnd(4) == 0 {
                s.delete(id);
            } else {
                s.save(id, vec![msg(StoredRole::User, &step.to_string())], "m", ConvMeta::default());
                // 更新时间可能撞在同一毫秒、也可能倒退（系统时间被调过）：挪向前后两个方向都要与整体排序一致
                if let Some(c) = s.conversations.get_mut(&id).map(Arc::make_mut) {
                    c.updated = rnd(50);
                }
                s.reposition(id);
            }
            let (order, rank) = (s.order.clone(), s.rank.clone());
            s.resort();
            assert_eq!(order, s.order, "step {step}");
            assert_eq!(rank, s.rank, "step {step}");
            for (i, &id) in s.order.iter().enumerate() {
                assert_eq!((s.position(id), s.nth(i).map(|c| c.id)), (Some(i), Some(id)));
            }
        }
        assert!(s.position(9999).is_none() && s.nth(s.len()).is_none());
        let n = s.len();
        assert_eq!(s.rows(n.saturating_sub(2)..n + 5).map(|(i, _)| i).collect::<Vec<_>>(), (n.saturating_sub(2)..n).collect::<Vec<_>>());
    }

    #[test]
    fn atomic_write_is_private_and_corrupt_settings_are_kept() {
        let dir = std::env::temp_dir().join(format!("silky-store-test-{}", std::process::id()));
        let path = dir.join("nested").join("settings.json");
        write_atomic(&path, b"{\"api_key\":\"k\"}").unwrap();
        assert_eq!(load_settings(Some(&path)).api_key, "k");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        }
        let leftovers = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(leftovers, 1, "临时文件已改名，不留残余");

        std::fs::write(&path, b"{\"api_key\": \"k\",}").unwrap();
        assert_eq!(load_settings(Some(&path)), Settings::default());
        assert!(path.with_extension("json.corrupt").exists(), "解析失败的设置文件留底");
        assert!(!format!("{:?}", Settings { api_key: "sk-secret".into(), ..Settings::default() }).contains("secret"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn next_id_survives_max_id_from_file_name() {
        let mut s = Store {
            settings: Settings::default(),
            conversations: HashMap::new(),
            trash: HashMap::new(),
            order: Vec::new(),
            scope: 0,
            settings_path: None,
            settings_staged: Cell::new(false),
            conv_dir: None,
            filter: String::new(),
            rank: HashMap::new(),
            disk: Disk { tx: None },
            last_id: u64::MAX,
        };
        s.save(u64::MAX, vec![msg(StoredRole::User, "x")], "m", ConvMeta::default());
        let id = s.next_id();
        assert_ne!(id, u64::MAX, "不与已有对话撞 id");
        assert!(s.get(id).is_none());
    }

    #[test]
    fn queued_writes_to_same_file_are_coalesced() {
        let (a, b) = (PathBuf::from("/x/a.json"), PathBuf::from("/x/b.json"));
        let write = |p: &PathBuf| DiskJob::Settings(p.clone(), Box::default());
        let (tx, _rx) = mpsc::channel();
        let later: VecDeque<DiskJob> =
            [write(&b), DiskJob::Flush(tx), write(&a)].into();
        assert!(!superseded(&write(&a), &later), "Flush 之后的写入不能顶掉 Flush 之前的");
        assert!(superseded(&write(&b), &later));
        assert!(superseded(&write(&a), &[DiskJob::Remove(a.clone())].into()));
        assert!(!superseded(&DiskJob::Remove(a.clone()), &[write(&a)].into()));
    }

    #[test]
    fn merge_keeps_what_only_the_other_side_changed() {
        let v = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        let base = v(r#"{"a":1,"b":{"x":1,"y":2},"list":[1,2],"keep":0}"#);
        let ours = v(r#"{"a":1,"b":{"x":9,"y":2},"list":[1,2],"keep":0}"#);
        let theirs = v(r#"{"a":5,"b":{"x":1,"y":7},"list":[3],"keep":0,"bars":true}"#);
        assert_eq!(merge3(&base, &ours, &theirs), v(r#"{"a":5,"b":{"x":9,"y":7},"list":[3],"keep":0}"#), "只读的旧字段不留在文件里");
        // 两边改了同一个字段：这次保存的算数
        let both = v(r#"{"a":1,"b":{"x":1,"y":2},"list":[9],"keep":0}"#);
        assert_eq!(merge3(&base, &both, &theirs)["list"], v("[9]"));
    }

    fn put(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn read_json(path: &Path) -> Value {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    /// 第一次启动：旧版的两个目录整个拷成这一版的，指向旧目录里文件的路径换成新目录；旧目录不动，之后也不再拷
    #[test]
    fn first_start_copies_the_old_dirs_and_repoints_paths() {
        let root = std::env::temp_dir().join(format!("silky-store-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (cfg, data) = (root.join("config"), root.join("data"));
        let (old_cfg, old_data) = (cfg.join(LEGACY_DIRS[0]), data.join(LEGACY_DIRS[0]));
        let bg = old_data.join("vn/bg.jpg");
        let att = old_data.join("attachments/a.png");
        put(&bg, b"jpg");
        put(&att, b"png");
        put(&old_data.join("models/depth.safetensors"), b"weights");
        put(&old_data.join("models/depth.part"), b"half");
        // 消息正文里贴了路径再接着说话：整句不是一个文件，不改
        let said = format!("{} 这张", bg.display());
        let conv = serde_json::json!({ "id": 1, "messages": [{ "text": said, "attachments": [{ "path": att }] }] });
        put(&old_data.join("conversations/1.json"), &serde_json::to_vec(&conv).unwrap());
        let settings = serde_json::json!({
            "api_key": "k",
            "vn": { "background": bg },
            "gone": old_data.join("vn/missing.jpg"),
            "near": data.join(format!("{}-old/vn/bg.jpg", LEGACY_DIRS[0])),
        });
        put(&old_cfg.join("settings.json"), &serde_json::to_vec_pretty(&settings).unwrap());
        put(Path::new(settings["near"].as_str().unwrap()), b"jpg");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(old_cfg.join("settings.json"), std::fs::Permissions::from_mode(0o600)).unwrap();
            std::fs::set_permissions(old_data.join("attachments"), std::fs::Permissions::from_mode(0o700)).unwrap();
        }

        let dirs = settle_dirs(Some(cfg.clone()), Some(data.clone()));
        let (new_cfg, new_data) = (cfg.join(APP_DIR), data.join(APP_DIR));
        assert_eq!((dirs.config.as_deref(), dirs.data.as_deref()), (Some(&*new_cfg), Some(&*new_data)));
        let s = read_json(&new_cfg.join("settings.json"));
        assert_eq!(s["vn"]["background"], serde_json::json!(new_data.join("vn/bg.jpg")));
        assert_eq!(s["api_key"], "k");
        assert_eq!(s["gone"], settings["gone"], "旧目录里没有的文件不认作路径");
        assert_eq!(s["near"], settings["near"], "按路径分量比，名字只是开头一样的目录不算");
        let c = read_json(&new_data.join("conversations/1.json"));
        assert_eq!(c["messages"][0]["attachments"][0]["path"], serde_json::json!(new_data.join("attachments/a.png")));
        assert_eq!(c["messages"][0]["text"], said.as_str());
        assert_eq!(std::fs::read(new_data.join("vn/bg.jpg")).unwrap(), b"jpg");
        assert!(!new_data.join("models/depth.part").exists());
        assert_eq!(read_json(&old_cfg.join("settings.json")), settings, "旧版的文件原样留着");
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&new_cfg.join("settings.json")), 0o600);
            assert_eq!(mode(&new_data.join("attachments")), 0o700);
            let ino = |p: &Path| std::fs::metadata(p).unwrap().ino();
            assert_eq!(ino(&new_data.join("models/depth.safetensors")), ino(&old_data.join("models/depth.safetensors")), "模型硬链接过去");
        }
        let leftovers: Vec<_> = [&cfg, &data]
            .iter()
            .flat_map(|d| std::fs::read_dir(d).unwrap().flatten())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "临时目录没清掉：{leftovers:?}");

        // 之后旧版再改什么，这边都不再拷
        put(&old_cfg.join("settings.json"), br#"{"api_key":"changed"}"#);
        settle_dirs(Some(cfg.clone()), Some(data.clone()));
        assert_eq!(read_json(&new_cfg.join("settings.json"))["api_key"], "k");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 安卓上配置和数据是同一个根：迁一次，两样都指向它；什么都没有的新装不建目录
    #[test]
    fn one_root_migrates_once_and_fresh_install_stays_empty() {
        let root = std::env::temp_dir().join(format!("silky-store-migrate1-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        put(&root.join(LEGACY_DIRS[0]).join("settings.json"), br#"{"api_key":"k"}"#);
        put(&root.join(LEGACY_DIRS[0]).join("conversations/1.json"), br#"{"id":1}"#);
        let dirs = settle_dirs(Some(root.clone()), Some(root.clone()));
        assert_eq!(dirs.config, Some(root.join(APP_DIR)));
        assert_eq!(dirs.data, Some(root.join(APP_DIR)));
        assert!(root.join(APP_DIR).join("settings.json").is_file());
        assert!(root.join(APP_DIR).join("conversations/1.json").is_file());

        // 几个旧目录都在：拷最新的那个
        let both = root.join("both");
        put(&both.join(LEGACY_DIRS[0]).join("settings.json"), br#"{"api_key":"new"}"#);
        put(&both.join(LEGACY_DIRS[1]).join("settings.json"), br#"{"api_key":"old"}"#);
        settle_dirs(Some(both.clone()), None);
        assert_eq!(read_json(&both.join(APP_DIR).join("settings.json"))["api_key"], "new");

        let fresh = root.join("fresh");
        let dirs = settle_dirs(Some(fresh.clone()), None);
        assert_eq!((dirs.config, dirs.data), (Some(fresh.join(APP_DIR)), None));
        assert!(!fresh.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 有一个根拷不成：已经拷好的另一个撤掉，这次两样都用旧目录，下次从头再迁
    #[cfg(unix)]
    #[test]
    fn failed_migration_rolls_back_and_keeps_using_the_old_dirs() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("silky-store-migrate2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (cfg, data) = (root.join("config"), root.join("data"));
        put(&cfg.join(LEGACY_DIRS[0]).join("settings.json"), br#"{"api_key":"k"}"#);
        let locked = data.join(LEGACY_DIRS[0]).join("conversations/1.json");
        put(&locked, br#"{"id":1}"#);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        // root 用户照样读得了，这个测试在那里没有意义
        if std::fs::read(&locked).is_ok() {
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        let dirs = settle_dirs(Some(cfg.clone()), Some(data.clone()));
        assert_eq!(dirs.config, Some(cfg.join(LEGACY_DIRS[0])));
        assert_eq!(dirs.data, Some(data.join(LEGACY_DIRS[0])));
        assert!(!cfg.join(APP_DIR).exists() && !data.join(APP_DIR).exists());
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();
        let dirs = settle_dirs(Some(cfg.clone()), Some(data.clone()));
        assert_eq!(dirs.data, Some(data.join(APP_DIR)));
        assert!(cfg.join(APP_DIR).join("settings.json").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 两个实例开着：另一个实例换了背景、填了密钥，这个实例调一个开关不能把它们盖回去
    #[test]
    fn saving_does_not_undo_what_another_instance_saved() {
        let dir = std::env::temp_dir().join(format!("silky-store-merge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("settings.json");
        write_atomic(&path, b"{\"api_key\":\"old\"}").unwrap();
        let mut store = Store {
            settings: load_settings(Some(&path)),
            conversations: HashMap::new(),
            trash: HashMap::new(),
            order: Vec::new(),
            scope: 0,
            rank: HashMap::new(),
            settings_path: Some(path.clone()),
            settings_staged: Cell::new(false),
            conv_dir: None,
            filter: String::new(),
            disk: Disk::spawn(),
            last_id: 0,
        };
        store.disk.send(DiskJob::SettingsLoaded(Box::new(store.settings.clone())));
        store.flush(std::time::Duration::from_secs(5));

        let mut other = load_settings(Some(&path));
        other.api_key = "new".into();
        other.backgrounds.chat = "/bg/new.jpg".into();
        write_atomic(&path, &serde_json::to_vec(&other).unwrap()).unwrap();

        assert!(store.update_settings(|s| s.reply_box = !s.reply_box));
        store.flush(std::time::Duration::from_secs(5));
        let saved = load_settings(Some(&path));
        assert_eq!((saved.api_key.as_str(), saved.backgrounds.chat.as_str()), ("new", "/bg/new.jpg"), "另一个实例的修改留着");
        assert_eq!(saved.reply_box, store.settings.reply_box, "这个实例的修改也在");

        // 再改一次：上次写下的算新的起点，另一个实例这期间改的还是留着
        let mut other = saved;
        other.model = "m2".into();
        write_atomic(&path, &serde_json::to_vec(&other).unwrap()).unwrap();
        assert!(store.update_settings(|s| s.reply_box = !s.reply_box));
        store.flush(std::time::Duration::from_secs(5));
        let saved = load_settings(Some(&path));
        assert_eq!((saved.model.as_str(), saved.api_key.as_str()), ("m2", "new"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 旧配置里的 bars 只在第一次读的时候换算：保存之后不能还留在文件里，否则下次启动又把改过的开关改回去
    #[test]
    fn a_legacy_field_is_gone_after_saving() {
        let dir = std::env::temp_dir().join(format!("silky-store-merge3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("settings.json");
        write_atomic(&path, br#"{"page":{"bars":true}}"#).unwrap();
        let settings = load_settings(Some(&path));
        let mut ours = settings.clone();
        ours.page.gray_bar = false;
        let (base, ours) = (serde_json::to_value(&settings).unwrap(), serde_json::to_value(&ours).unwrap());
        write_atomic(&path, &serde_json::to_vec(&merge_settings(Some(&base), &ours, &path)).unwrap()).unwrap();
        assert!(!load_settings(Some(&path)).page.gray_bar);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 文件坏了、不见了都不妨碍保存
    #[test]
    fn merging_falls_back_to_our_settings() {
        let dir = std::env::temp_dir().join(format!("silky-store-merge2-{}", std::process::id()));
        let path = dir.join("settings.json");
        let ours = serde_json::to_value(Settings::default()).unwrap();
        assert_eq!(merge_settings(Some(&ours), &ours, &path), ours, "还没有文件");
        write_atomic(&path, b"{ not json").unwrap();
        assert_eq!(merge_settings(Some(&ours), &ours, &path), ours, "文件坏了");
        let mut base = ours.clone();
        base["reply_box"] = Value::Bool(!base["reply_box"].as_bool().unwrap());
        write_atomic(&path, br#"{"model":{"not":"a string"}}"#).unwrap();
        assert_eq!(merge_settings(Some(&base), &ours, &path), ours, "合并出来读不回去");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn title_matches_joining_every_word() {
        // 原实现：整条消息压成一行再截断。只拼到够用为止的结果必须与它一致
        let reference = |text: &str| {
            let line = crate::util::sanitize_text(text, true).split_whitespace().collect::<Vec<_>>().join(" ");
            let mut g = line.graphemes(true);
            let mut out: String = g.by_ref().take(TITLE_CHARS).collect();
            if g.next().is_some() {
                out.push('…');
            }
            if out.is_empty() { "新对话".to_owned() } else { out }
        };
        let flags = "🇨🇳🇺🇸".repeat(20);
        let cases = [
            "a ".repeat(100),
            "x".repeat(70_000),
            format!("{} \u{301}\u{301} 尾", "e".repeat(TITLE_CHARS - 1)),
            format!("{}{flags}", "a".repeat(TITLE_CHARS - 3)),
            format!("{}👨\u{200D}👩\u{200D}👧 more", "a ".repeat(13)),
            "\u{1}\u{202E} \u{B}a\u{C}b\r\nc\u{2028}d".to_owned(),
            "   ".to_owned(),
            "短".to_owned(),
        ];
        for t in cases {
            assert_eq!(title_from(&[msg(StoredRole::User, &t)]), reference(&t), "{t:?}");
        }
    }

    #[test]
    fn title_drops_bidi_controls() {
        assert_eq!(title_from(&[msg(StoredRole::User, "abc\u{202E}fdp.exe")]), "abcfdp.exe");
    }

    #[test]
    fn title_cuts_on_grapheme_boundaries() {
        // 第 TITLE_CHARS 个字素是一个 ZWJ 连起来的家庭 emoji：整个保留，不从中间切开
        let family = "👨\u{200D}👩\u{200D}👧";
        let text = format!("{}{family}尾巴", "a".repeat(TITLE_CHARS - 1));
        let t = title_from(&[msg(StoredRole::User, &text)]);
        assert_eq!(t, format!("{}{family}…", "a".repeat(TITLE_CHARS - 1)));
    }

    #[cfg(unix)]
    #[test]
    fn load_skips_conversation_files_that_are_not_regular_files() {
        let dir = std::env::temp_dir().join(format!("silky-store-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conv = |id| Conversation {
            id,
            title: String::new(),
            created: 0,
            updated: 0,
            model: String::new(),
            messages: vec![msg(StoredRole::User, "hi")], meta: ConvMeta::default(), mark: Default::default(),
        };
        std::fs::write(dir.join("1.json"), serde_json::to_vec(&conv(1)).unwrap()).unwrap();
        // 指向普通文件的链接照常读入；指向目录的（FIFO、设备同理）跳过，而不是读它
        std::os::unix::fs::symlink(dir.join("1.json"), dir.join("2.json")).unwrap();
        std::os::unix::fs::symlink(&dir, dir.join("3.json")).unwrap();
        let loaded = load_conversations(&dir);
        let mut ids: Vec<u64> = loaded.keys().copied().collect();
        ids.sort_unstable();
        assert_eq!(ids, [1, 2]);
        assert_eq!(loaded[&2].title, "hi");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 很多文件时几个线程一起读：一个都不少，坏文件跳过
    #[test]
    fn loading_many_files_in_parallel_reads_them_all() {
        let dir = std::env::temp_dir().join(format!("silky-store-par-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for id in 1..=200u64 {
            let conv = Conversation { id, title: String::new(), created: 0, updated: 0, model: String::new(), messages: vec![msg(StoredRole::User, &id.to_string())] , meta: ConvMeta::default(), mark: Default::default() };
            std::fs::write(dir.join(format!("{id}.json")), serde_json::to_vec(&conv).unwrap()).unwrap();
        }
        std::fs::write(dir.join("201.json"), b"not json").unwrap();
        let loaded = load_conversations(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(loaded.len(), 200);
        assert!(loaded.iter().all(|(id, c)| c.id == *id && c.title == id.to_string()));
    }

    /// 快照排在写盘线程的队列里：写的是保存那一刻的内容。排队期间又存了一份的话，旧的那份跳过
    #[test]
    fn saved_snapshots_reach_the_disk() {
        let dir = std::env::temp_dir().join(format!("silky-store-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = Store {
            settings: Settings::default(),
            conversations: HashMap::new(),
            trash: HashMap::new(),
            order: Vec::new(),
            scope: 0,
            rank: HashMap::new(),
            settings_path: None,
            settings_staged: Cell::new(false),
            conv_dir: Some(dir.clone()),
            filter: String::new(),
            disk: Disk::spawn(),
            last_id: 0,
        };
        s.save(7, vec![msg(StoredRole::User, "第一版")], "m", ConvMeta::default());
        s.save(7, vec![msg(StoredRole::User, "第二版")], "", ConvMeta::default());
        s.flush(std::time::Duration::from_secs(10));
        let disk: Conversation = serde_json::from_slice(&std::fs::read(dir.join("7.json")).unwrap()).unwrap();
        assert_eq!((&*disk.messages[0].text, disk.model.as_str()), ("第二版", "m"), "模型留空时沿用之前的");
        assert_eq!(disk.created, s.get(7).unwrap().created, "创建时间不随保存改变");
        s.delete(7);
        s.flush(std::time::Duration::from_secs(10));
        assert!(!dir.join("7.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
        let c = |text: &str| {
        Arc::new(Conversation { id: 1, title: String::new(), created: 0, updated: 0, model: String::new(), messages: vec![msg(StoredRole::User, text)] , meta: ConvMeta::default(), mark: Default::default() })
    };
        let a = PathBuf::from("/x/1.json");
        assert!(superseded(&DiskJob::Save(a.clone(), c("旧")), &[DiskJob::Save(a.clone(), c("新"))].into()));
        assert!(!superseded(&DiskJob::Save(a, c("旧")), &[DiskJob::Save(PathBuf::from("/x/2.json"), c("新"))].into()));
    }

    #[test]
fn settings_drag_batches_changes_and_flushes_on_background() {
    let mut store = Store::blank(Vec::new());
    let (tx, rx) = mpsc::channel();
    store.disk = Disk { tx: Some(tx) };
    store.settings_path = Some("settings.json".into());

    assert!(store.stage_section(|st| &mut st.page, |p| p.fps_cap = 90));
    assert!(!store.stage_section(|st| &mut st.page, |p| p.fps_cap = 110));
    assert_eq!(store.settings.page.fps_cap, 110);
    assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));

    store.save_staged_settings();
    let DiskJob::Settings(_, saved) = rx.try_recv().unwrap() else { panic!("应当排队保存") };
    assert_eq!(saved.page.fps_cap, 110);
    store.save_staged_settings();
    assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));

    assert!(store.stage_section(|st| &mut st.page, |p| p.fps_cap = 120));
    store.write_now();
    let DiskJob::Settings(_, saved) = rx.try_recv().unwrap() else { panic!("切后台应先排队保存") };
    assert_eq!(saved.page.fps_cap, 120);
    assert!(matches!(rx.try_recv(), Ok(DiskJob::Flush(_))));
}

#[test]
    fn conversation_id_follows_file_name() {
        assert_eq!(file_id(Path::new("/x/42.json")), Some(42));
        assert_eq!(file_id(Path::new("/x/copy of 42.json")), None);
    }

    #[test]
    fn settings_roundtrip_with_missing_fields() {
        let s: Settings = serde_json::from_str(r#"{"api_key":"k"}"#).unwrap();
        assert_eq!(s.api_url, DEFAULT_API_URL);
        assert_eq!(s.api_key, "k");
        assert_eq!(s.protocol, Protocol::H1);
        assert!(s.configured());
        assert!(s.vn.background.is_empty(), "旧配置没有视觉小说一项：纯黑背景");
        let v = Settings { vn: VnSettings { background: "/d/vn/bg-1.png".into(), characters: Vec::new(), ..VnSettings::default() }, ..Settings::default() };
        assert_eq!(serde_json::from_str::<Settings>(&serde_json::to_string(&v).unwrap()).unwrap(), v);
        // 人物：旧配置里没有登场开关时默认登场
        let c: Settings =
            serde_json::from_str(r#"{"vn":{"characters":[{"id":1,"name":"A","forms":[{"id":2,"state":"笑","kind":"live2d","path":"/m.json"}]}]}}"#)
                .unwrap();
        assert!(c.vn.characters[0].on_stage);
        assert_eq!(c.vn.characters[0].forms[0].kind, FormKind::Rig);
        assert_eq!(serde_json::from_str::<Settings>(&serde_json::to_string(&c).unwrap()).unwrap(), c);
    }

    /// 版本之间 Surface 增减：tune、lights 的长度对不上时不能让整个设置文件作废
    #[test]
    fn glass_arrays_of_a_different_length_keep_the_settings() {
        let short: Settings = serde_json::from_str(r#"{"api_key":"k","glass":{"surfaces":{"tune":[{"opacity":0.25}]},"lights":[]}}"#).unwrap();
        assert_eq!(short.api_key, "k");
        assert_eq!(short.glass.surfaces.tune(Surface::ALL[0]).opacity, 0.25);
        assert_eq!(short.glass.surfaces.tune(Surface::ALL[1]), GlassTune::default());
        assert_eq!(short.glass.lights, [UnifiedLight::default(); 2]);
        let extra = vec![serde_json::json!({ "veil": 0.1 }); Surface::ALL.len() + 5];
        let long: Settings = serde_json::from_value(serde_json::json!({ "api_key": "k", "glass": { "surfaces": { "tune": extra } } })).unwrap();
        assert_eq!(long.api_key, "k");
        assert_eq!(long.glass.surfaces.tune(Surface::NewChat).veil, 0.1);
        let same = Settings::default();
        assert_eq!(serde_json::from_str::<Settings>(&serde_json::to_string(&same).unwrap()).unwrap(), same);
    }

    #[test]
    fn service_settings_roundtrip_and_hide_keys() {
        let mut s = Settings {
            search: SearchSettings { enabled: true, provider: SearchKind::Brave, endpoint: String::new(), key: "brv-secret".into() },
            ..Settings::default()
        };
        s.tts.key = "tts-secret".into();
        s.media_gen.image.key = "img-secret".into();
        s.media_gen.video = GenModel { enabled: true, key: "vid-secret".into(), seconds: "4".into(), ..GenModel::default() };
        s.mcp.push(McpServerConfig { name: "fs".into(), line: "npx -y x".into(), enabled: true });
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains(r#""provider":"brave""#), "{json}");
        assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), s);
        let dbg = format!("{s:?}");
        assert!(!dbg.contains("secret"), "{dbg}");
        // 旧配置没有这些字段、或服务商名不认识时取默认值
        let old: Settings = serde_json::from_str(r#"{"search":{"provider":"bing"},"mcp":[{"name":"a","line":"b"}]}"#).unwrap();
        assert_eq!(old.search.provider, SearchKind::Tavily);
        assert!(old.mcp[0].enabled);
        assert!(old.media_gen.image.ai_decides && old.media_gen.image.enabled && old.media_gen.video.enabled, "旧配置：生成默认开着，由 AI 决定");
        assert!(!SearchSettings::default().configured());
        assert!(SearchSettings { provider: SearchKind::SearXng, endpoint: "http://x".into(), ..Default::default() }.configured());
    }

    #[test]
    fn protocol_serializes_compactly_and_tolerates_unknown_values() {
        let s = Settings { protocol: Protocol::H3, ..Settings::default() };
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains(r#""protocol":"h3""#), "{json}");
        assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), s);
        let s: Settings = serde_json::from_str(r#"{"protocol":"h9"}"#).unwrap();
        assert_eq!(s.protocol, Protocol::H1);
        assert_eq!(Protocol::ALL.map(Protocol::index), [0, 1, 2]);
    }

#[test]
    fn welcome_is_only_created_on_a_fresh_install() {
    let root = std::env::temp_dir().join(format!("silky-welcome-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
    let mut store = Store::blank(Vec::new());
    store.settings_path = Some(root.join("config/settings.json"));
    store.conv_dir = Some(root.join("data/conversations"));
    let id = store.create_welcome().expect("fresh install gets a guide");
    let conversation = store.get(id).unwrap();
        assert_eq!(conversation.messages.len(), 2);
    assert!(conversation.messages[1].text.contains("API"));
    assert!(store.create_welcome().is_none());
    store.conversations.clear();
    std::fs::create_dir_all(root.join("data/conversations")).unwrap();
    assert!(store.create_welcome().is_none(), "deleting the guide does not recreate it");
    let _ = std::fs::remove_dir_all(&root);
    }

#[test]
    fn flush_reports_write_failure_until_the_path_is_saved() {
    let path = std::env::temp_dir().join(format!("silky-flush-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    let disk = Disk::spawn();
    disk.send(DiskJob::Remove(path.clone()));
        let (tx, rx) = mpsc::channel();
    disk.send(DiskJob::Flush(tx));
    assert!(!rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap());
    std::fs::remove_dir(&path).unwrap();
    disk.send(DiskJob::Remove(path));
    let (tx, rx) = mpsc::channel();
    disk.send(DiskJob::Flush(tx));
    assert!(rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap());
}

#[test]
fn disk_gathers_snapshots_until_quiet_and_stops_at_flush() {
    let (tx, rx) = mpsc::channel();
    let mut queue = VecDeque::new();
    let t = std::time::Instant::now();
    // 发送端关了：手里的直接写
    drop(tx);
    gather(&rx, &mut queue);
    assert!(t.elapsed() < QUIET, "没人再发就不等");

    let (tx, rx) = mpsc::channel();
    let path = PathBuf::from("/nowhere/1.json");
    let sender = std::thread::spawn(move || {
        for _ in 0..3 {
            tx.send(DiskJob::Remove(path.clone())).unwrap();
            std::thread::sleep(QUIET / 4);
    }
        let (done, _) = mpsc::channel();
        tx.send(DiskJob::Flush(done)).unwrap();
        std::thread::sleep(HOLD * 2);
    });
    let t = std::time::Instant::now();
    gather(&rx, &mut queue);
    assert_eq!(queue.len(), 4, "接连来的都攒下，Flush 一到就动手");
    assert!(t.elapsed() < HOLD, "Flush 不等攒满");
    sender.join().unwrap();
}

    #[test]
    fn trash_keeps_restores_and_purges() {
        let conv = |id: u64| Conversation { id, title: format!("t{id}"), created: id, updated: id, model: String::new(), messages: Vec::new(), meta: ConvMeta::default(), mark: Default::default() };
        let mut s = Store::blank((1..=3).map(conv).collect());
        s.trash(2);
        assert_eq!((s.len(), s.trash_len()), (2, 1));
        assert!(s.get(2).is_none() && s.trashed()[0].mark.trashed > 0);
        // 回收站里的不会被晚到的落盘拉回对话记录
        s.save(2, vec![], "", ConvMeta::default());
        s.save(2, vec![msg(StoredRole::User, "晚到的")], "", ConvMeta::default());
        assert!(s.get(2).is_none());
        s.restore(2);
        assert_eq!((s.len(), s.trash_len()), (3, 0));
        assert_eq!(s.get(2).map(|c| c.mark.trashed), Some(0));
        assert_eq!(s.position(2), Some(1), "按原来的更新时间排回原处");
        s.trash(1);
        s.trash(3);
        assert_eq!(s.trashed().iter().map(|c| c.id).collect::<Vec<_>>().len(), 2);
        s.purge(1);
        assert_eq!(s.trash_len(), 1);
        s.purge_all();
        assert_eq!((s.len(), s.trash_len()), (1, 0));
    }
