//! “恢复默认”按钮：与接口的连接测试同一套节奏。点下去先换成“正在恢复…”、字上扫着流光（至少 MIN_BUSY，见 services_panel），
//! 然后才真的恢复、换成“已恢复”（强调色），过一会儿换回“恢复默认”。
//! 恢复以后设置不再“改过”，按钮本来就要拿掉的地方（只在改过时显示）等“已恢复”放完再拿掉（shown）

use std::collections::HashMap;
use std::time::{Duration, Instant};

use silky_flat::*;

use crate::i18n::tr;
use crate::view::widgets::kit::Act;
use crate::view::World;

/// “已恢复”留多久再换回原来的字（同工作台的 ACT_SHOWN）
const DONE_SHOWN: Duration = Duration::from_millis(1400);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Busy,
    Done,
}

/// 各个恢复默认按钮此刻在哪一步（按 key 区分）
#[derive(Default)]
pub(in crate::view) struct Resets {
    phase: HashMap<Str, Phase>,
    tasks: HashMap<Str, Task<()>>,
}

/// 按钮的状态放在世界里的哪一处：设置抽屉、玻璃页面各有一份
pub(in crate::view) type Home = fn(&mut World) -> &mut Resets;

pub(in crate::view) fn settings_home(w: &mut World) -> &mut Resets {
    &mut w.settings.resets
}

pub(in crate::view) fn glass_home(w: &mut World) -> &mut Resets {
    &mut w.glass_page.resets
}

impl Resets {
    /// 正在恢复或刚恢复完：按钮留着，放完“已恢复”
    pub(in crate::view) fn shown(&self, key: &str) -> bool {
        self.phase.contains_key(key)
    }

    /// 按钮此刻的字与到哪一步
    pub(in crate::view) fn act(&self, key: &str) -> (&'static str, Act) {
        match self.phase.get(key) {
            Some(Phase::Busy) => (tr("正在恢复…"), Act::Busy),
            Some(Phase::Done) => (tr("已恢复"), Act::Done),
            None => (tr("恢复默认"), Act::Idle),
        }
    }
}

/// 点下恢复默认：先“正在恢复…”至少 MIN_BUSY，再做 f，换成“已恢复”，过一会儿换回来。正在恢复中的再按不算
pub(in crate::view) fn reset(w: &mut World, home: Home, key: impl Into<Str>, fx: &mut Fx<World>, f: impl FnOnce(&mut World, &mut Fx<World>) + 'static) {
    let key: Str = key.into();
    if home(w).phase.get(&key) == Some(&Phase::Busy) {
        return;
    }
    let started: Instant = silky_flat::now();
    home(w).phase.insert(key.clone(), Phase::Busy);
    let k = key.clone();
    let post = fx.post();
    let task = fx.spawn(async move {
        super::services_panel::hold_busy(started).await;
        let done = k.clone();
        let alive = post
            .ask(move |w, fx| {
                f(w, fx);
                home(w).phase.insert(done, Phase::Done);
            })
            .await
            .is_ok();
        if !alive {
            return;
        }
        silky_flat::Timer::after(DONE_SHOWN).await;
        let _ = post
            .ask(move |w, _| {
                let r = home(w);
                if r.phase.get(&k) == Some(&Phase::Done) {
                    r.phase.remove(&k);
                }
                r.tasks.remove(&k);
            })
            .await;
    });
    home(w).tasks.insert(key, task);
}
