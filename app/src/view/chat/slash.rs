//! 执行斜杠命令（拆法见 ai/slash.rs）与快捷回复：一条条按顺序做，前一条的结果交给后一条。
//! /gen 要等 AI 写完：剩下的命令等它回来再接着做

use std::collections::VecDeque;

use silky_flat::*;

use crate::ai::slash::{self, Cmd};
use crate::data::store::PresetRole;
use crate::i18n::{tr, trf};
use crate::text::message::Role;
use crate::view::World;

/// 一段命令最多几条（快捷回复里写成死循环也停得下来）
const MAX_CMDS: usize = 64;

impl World {
    /// 输入框里发出的是命令，或者点了一个写着命令的快捷回复
    pub(crate) fn run_script(&mut self, text: &str, fx: &mut Fx<Self>) {
        match slash::parse(text) {
            Ok(cmds) if cmds.len() <= MAX_CMDS => self.run_cmds(cmds.into(), String::new(), fx),
            Ok(_) => self.input.set_note(Some(tr("命令太多了，一次最多 64 条").into())),
            Err(bad) => self.input.set_note(Some(trf("不是命令：{}", &[&bad]).into())),
        }
    }

    /// 点了第 i 个快捷回复：写着命令的执行，别的当作一条消息发出去（设成放进输入框的放进输入框）
    pub(crate) fn run_quick(&mut self, i: usize, fx: &mut Fx<Self>) {
        let Some(q) = self.store.settings.quick.items.get(i).cloned() else { return };
        let text = q.text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        if slash::is_script(&text) {
            self.run_script(&text, fx);
        } else if q.insert {
            let env = self.chat.macro_env(&self.store.settings, self.chat.character);
            let text = crate::ai::macros::expand(&text, &env);
            self.put_draft(&text, fx);
        } else {
            let env = self.chat.macro_env(&self.store.settings, self.chat.character);
            let text = crate::ai::macros::expand(&text, &env);
            self.chat.send(text, Vec::new(), &mut self.store, fx);
        }
    }

    fn run_cmds(&mut self, mut cmds: VecDeque<Cmd>, mut pipe: String, fx: &mut Fx<Self>) {
        while let Some(mut c) = cmds.pop_front() {
            // 参数里的宏与 {{pipe}}；没写参数的拿前一条的结果
            let env = self.chat.macro_env(&self.store.settings, self.chat.character);
            let fill = |t: &str| crate::ai::macros::expand(&t.replace("{{pipe}}", &pipe), &env);
            c.rest = if c.rest.is_empty() { pipe.clone() } else { fill(&c.rest) };
            for (_, v) in &mut c.named {
                *v = fill(v);
            }
            // 宏改过的变量写回去
            *self.chat.vars.borrow_mut() = env.vars.into_inner();
            let globals = env.globals.into_inner();
            if globals != self.store.settings.global_vars {
                self.store.update_settings(|s| s.global_vars = globals);
            }
            match self.run_cmd(&c, fx) {
                Ok(Step::Out(out)) => pipe = out,
                Ok(Step::Wait(prompt)) => {
                    self.gen_then(prompt, cmds, fx);
                    return;
                }
                Err(e) => {
                    self.input.set_note(Some(trf("/{}：{}", &[&c.name, &e]).into()));
                    return;
                }
            }
        }
    }

    /// /gen：拿当前对话的提示词与上下文，末尾加上要求，写好了接着做剩下的命令
    fn gen_then(&mut self, prompt: String, rest: VecDeque<Cmd>, fx: &mut Fx<Self>) {
        let s = self.store.settings.clone();
        if !s.configured() {
            self.input.set_note(Some(tr("/gen：先填写 API 地址与 Key").into()));
            return;
        }
        let system: Vec<String> = self.chat.prompt_preview(&self.store).into_iter().filter(|b| b.inject.is_none()).map(|b| b.text).collect();
        let syntax = crate::ai::tools::Syntax::for_reply(&s);
        let (history, _) = self.chat.reply_context(&syntax, &s, 0);
        let mut msgs = Vec::new();
        if !system.is_empty() {
            msgs.push(serde_json::json!({ "role": "system", "content": system.join("\n\n") }));
        }
        for m in history.iter().filter(|m| !m.text.is_empty()) {
            msgs.push(serde_json::json!({ "role": if m.role == Role::User { "user" } else { "assistant" }, "content": m.text }));
        }
        msgs.push(serde_json::json!({ "role": "user", "content": prompt }));
        self.input.set_note(Some(tr("正在生成…").into()));
        let fut = self.chat.backend.complete(crate::ai::backend::Endpoint::chat(&s, &s.model), msgs);
        let post = fx.post();
        fx.spawn(async move {
            let reply = fut.await;
            post.send(move |w: &mut World, fx| {
                w.input.set_note(None);
                match reply {
                    Ok(text) => w.run_cmds(rest, crate::text::markdown::strip_think(&text).trim().to_owned(), fx),
                    Err(e) => w.input.set_note(Some(trf("/gen：{}", &[&e]).into())),
                }
            });
        })
        .detach();
    }

    fn run_cmd(&mut self, c: &Cmd, fx: &mut Fx<Self>) -> Result<Step, String> {
        let out = |t: &str| Ok(Step::Out(t.to_owned()));
        let empty = || Ok(Step::Out(String::new()));
        let arg = c.rest.trim();
        match c.name.as_str() {
            "help" | "?" => {
                let lines: Vec<String> = slash::HELP.iter().map(|(k, v)| format!("{k}　{}", tr(v))).collect();
                self.input.set_note(Some(lines.join("\n").into()));
                empty()
            }
            "echo" => {
                self.input.set_note(Some(arg.to_owned().into()));
                out(arg)
            }
            "pass" => out(arg),
            "gen" | "genraw" => {
                if arg.is_empty() {
                    return Err(tr("要写让 AI 写什么").into());
                }
                Ok(Step::Wait(arg.to_owned()))
            }
            "setinput" => {
                self.put_draft(arg, fx);
                out(arg)
            }
            "impersonate" | "imp" | "代写" => {
                self.chat.impersonate(&mut self.store, fx);
                empty()
            }
            "regenerate" | "regen" => {
                let (id, _) = self.chat.last_sent().ok_or_else(|| tr("对话里还没有消息").to_owned())?;
                self.chat.retry(id, &mut self.store, fx);
                empty()
            }
            "trigger" => {
                if self.chat.busy() {
                    return Err(tr("AI 还在回复").into());
                }
                self.chat.start_reply(&mut self.store, fx);
                empty()
            }
            "send" => {
                if arg.is_empty() {
                    return Err(tr("要写发什么").into());
                }
                self.chat.push_user(arg.to_owned(), &mut self.store, fx);
                out(arg)
            }
            "hide" | "unhide" => {
                let (a, b) = slash::range(arg).ok_or_else(|| tr("写消息的编号，比如 3 或 2-5").to_owned())?;
                let n = self.chat.set_ghosts(a, b, c.name == "hide", &mut self.store);
                Ok(Step::Out(n.to_string()))
            }
            "cut" | "del" => {
                let (a, b) = slash::range(arg).ok_or_else(|| tr("写消息的编号，比如 3 或 2-5").to_owned())?;
                let n = self.chat.cut(a, b, &mut self.store, fx);
                Ok(Step::Out(n.to_string()))
            }
            "note" => {
                self.chat.author_note.text = arg.to_owned();
                self.after_note();
                out(arg)
            }
            "note-depth" | "depth" => {
                self.chat.author_note.depth = arg.parse().map_err(|_| tr("写一个数").to_owned())?;
                self.after_note();
                out(arg)
            }
            "note-frequency" | "freq" | "note-freq" => {
                self.chat.author_note.every = arg.parse().map_err(|_| tr("写一个数").to_owned())?;
                self.after_note();
                out(arg)
            }
            "note-role" => {
                self.chat.author_note.role = match arg.to_lowercase().as_str() {
                    "system" => PresetRole::System,
                    "user" => PresetRole::User,
                    "assistant" | "char" => PresetRole::Assistant,
                    _ => return Err(tr("写 system、user 或 assistant").into()),
                };
                self.after_note();
                out(arg)
            }
            "persona" => {
                let id = self.store.settings.personas.iter().find(|p| p.name.trim().eq_ignore_ascii_case(arg)).map(|p| p.id).ok_or_else(|| trf("没有叫“{}”的身份", &[&arg]))?;
                self.use_persona(id, fx);
                out(arg)
            }
            name if name.ends_with("var") => self.var_cmd(c),
            _ => Err(tr("不认得这个命令，/help 看看有哪些").into()),
        }
    }

    /// 改了作者注释：存进对话，工作台开着的话跟上
    fn after_note(&mut self) {
        self.chat.persist(&mut self.store);
        self.studio.load_chat(&self.chat.author_note);
        self.studio.reload(&self.store);
    }

    /// 变量的命令：setvar、getvar、addvar、incvar、decvar、flushvar，以及 global 的那一套
    fn var_cmd(&mut self, c: &Cmd) -> Result<Step, String> {
        let global = c.name.contains("global");
        let op = c.name.replace("global", "");
        // 名字写在 key= 里，或者是第一个词（setvar 的值是其余的）
        let (key, value) = match c.arg("key").or_else(|| c.arg("name")) {
            Some(k) => (k.to_owned(), c.rest.clone()),
            None => {
                let mut it = c.rest.splitn(2, char::is_whitespace);
                (it.next().unwrap_or("").to_owned(), it.next().unwrap_or("").trim().to_owned())
            }
        };
        if key.is_empty() {
            return Err(tr("要写变量名：key=名字").into());
        }
        let mut vars = if global { self.store.settings.global_vars.clone() } else { self.chat.vars.borrow().clone() };
        let num = |v: &str| v.trim().parse::<f64>().ok();
        let show = |x: f64| if x.fract() == 0.0 && x.abs() < 1e15 { format!("{}", x as i64) } else { x.to_string() };
        let result = match op.as_str() {
            "getvar" => vars.get(&key).cloned().unwrap_or_default(),
            "setvar" => {
                vars.insert(key, value.clone());
                value
            }
            "addvar" => {
                let old = vars.get(&key).cloned().unwrap_or_default();
                let next = match (num(&old), num(&value)) {
                    (Some(a), Some(b)) => show(a + b),
                    _ => format!("{old}{value}"),
                };
                vars.insert(key, next.clone());
                next
            }
            "incvar" | "decvar" => {
                let old = vars.get(&key).and_then(|v| num(v)).unwrap_or(0.0);
                let next = show(if op == "incvar" { old + 1.0 } else { old - 1.0 });
                vars.insert(key, next.clone());
                next
            }
            "flushvar" => {
                vars.remove(&key);
                String::new()
            }
            _ => return Err(tr("不认得这个命令，/help 看看有哪些").into()),
        };
        if global {
            self.store.update_settings(|s| s.global_vars = vars);
        } else {
            *self.chat.vars.borrow_mut() = vars;
            self.chat.persist(&mut self.store);
        }
        Ok(Step::Out(result))
    }
}

/// 一条命令做完以后
enum Step {
    /// 结果交给下一条
    Out(String),
    /// 要等 AI 按这个要求写完（/gen）
    Wait(String),
}
