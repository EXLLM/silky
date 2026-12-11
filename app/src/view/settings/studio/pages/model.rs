//! API 配置与模型参数、多模态与识别模型、通知与文件。

use silky_flat::Ui;
use silky_flat::*;

use crate::ai::prompt;
use crate::data::store::{RecognizeApi, Settings, PARAMS};
use crate::i18n::{tr, trf};
use crate::view::widgets::kit::{Act, Kit, PLAIN};
use crate::view::settings::studio::parts::*;
use crate::view::settings::studio::Studio;
use crate::view::World;

use super::*;

pub(super) fn pick_profile(w: &mut World, id: u64, fx: &mut Fx<World>) {
    w.studio.use_profile(id, &mut w.store, fx);
}

pub(super) fn model(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let s = &w.studio;
    let st = &w.store.settings;
    let items: Vec<(u64, String)> = st.api_profiles.iter().map(|p| (p.id, p.name.clone())).collect();
    card(kit, ui, 0, |ui| {
        title(ui, tr("API 配置"));
        hint(ui, tr("保存多套地址、Key、模型和参数，点一下就换。正在用的配置随改随存"));
        item_chips(kit, ui, &items, st.active_api, pick_profile, tr("保存当前为新配置"), |w, _| w.studio.add_profile(&mut w.store));
        if let Some(p) = st.api_profiles.iter().find(|p| p.id == s.profile) {
            let id = p.id;
            ui.node(&ROW_END, 1, |ui| {
                ui.node(&ROW_FILL, 0, |ui| {
                    labeled(ui, tr("配置名称"), |ui| kit.field(ui, 0, &s.name, tr("名称"), get_name, commit_on))
                });
                act_pill(kit, ui, s, &format!("profile-delete-{id}"), tr("删除配置"), tr("正在删除…"), tr("已删除"), move |w, fx| {
                    Studio::act(w, format!("profile-delete-{id}"), fx, move |w, _| w.studio.delete_profile(id, &mut w.store));
                });
            });
        }
        labeled(ui, tr("API 地址"), |ui| kit.field(ui, 0, &s.api_url, "https://api.deepseek.com", get_api_url, commit_on));
        labeled(ui, "API Key", |ui| kit.field(ui, 0, &s.api_key, "sk-…", get_api_key, commit_on));
        labeled(ui, tr("模型"), |ui| kit.field(ui, 0, &s.api_model, tr("模型名称"), get_api_model, commit_on));
    });
    let meta = s.metas.get(&st.model);
    card(kit, ui, 1, |ui| {
        ui.node(&ROW_END, 0, |ui| {
            ui.node(&ROW_FILL, 0, |ui| ui.text(&PLAIN, &TITLE, tr("后端模型参数")));
            let (label, act) = if s.fetching { (tr("正在获取…"), Act::Busy) } else { (tr("获取"), Act::Idle) };
            pill(kit, ui, 1, label, act, |w, fx| w.studio.fetch_params(&w.store, fx));
        });
        // 换了模型：旧名字飘走、新名字升起
        let shown = if st.model.is_empty() { tr("未选择") } else { st.model.as_str() };
        live(ui, &trf("当前模型：{}", &[&shown]), false);
        if let Some(e) = &s.fetch_error {
            live(ui, e, true);
        }
        match meta {
            // 取回来的参数整段淡入升起；换了模型是新的一段，再来一遍
            Some(m) => ui.node(&FRESH, hash(&st.model) | 1, |ui| {
                let num = |v: Option<u64>| v.map_or(tr("未提供").to_owned(), |n| n.to_string());
                live(ui, &trf("上下文长度：{}　最大输出：{}", &[&(num(m.context_length)), &(num(m.max_output_tokens))]), false);
                if !m.supported_parameters.is_empty() {
                    live(ui, &trf("支持的参数：{}", &[&(m.supported_parameters.join(tr("、")))]), false);
                }
                if !m.default_parameters.is_empty() {
                    let d: Vec<String> = m.default_parameters.iter().map(|(k, v)| format!("{k} = {v}")).collect();
                    live(ui, &trf("默认值：{}", &[&(d.join(tr("、")))]), false);
                    act_pill(kit, ui, s, "apply-defaults", tr("填入默认值"), tr("正在填入…"), tr("已填入"), |w, fx| {
                        Studio::act(w, "apply-defaults", fx, |w, fx| w.studio.apply_defaults(&mut w.store, fx))
                    });
                }
                if m.context_length.is_none() && m.max_output_tokens.is_none() && m.supported_parameters.is_empty() {
                    live(ui, tr("这个接口的模型列表只给了名字，没有提供参数"), false);
                }
            }),
            None if !s.metas.is_empty() => live(ui, tr("模型列表里没有当前模型"), false),
            None => {}
        }
    });
    let supported = meta.map(|m| m.supported_parameters.clone()).unwrap_or_default();
    let extra_error = st.params.extra_error();
    card(kit, ui, 2, |ui| {
        title(ui, tr("调节模型参数"));
        hint(ui, tr("留空的不发送，由服务端决定"));
        ui.node(&SPEC, 1, |ui| {
            for (i, (p, f)) in PARAMS.iter().zip(&s.params).enumerate() {
                let declared = supported.is_empty() || supported.iter().any(|x| x == p.key);
                let label = if declared { tr(p.label).to_owned() } else { trf("{}（服务端没有声明支持）", &[&tr(p.label)]) };
                let hint_text = p.hint;
                let get = get_param(i);
                ui.node(&PARAM_BOX, i as u64, |ui| labeled(ui, &label, |ui| kit.field(ui, 0, f, hint_text, get, commit_on)));
            }
        });
        labeled(ui, tr("额外参数（JSON 对象，并入请求体）"), |ui| {
            area(ui, &s.extra, "{\"logit_bias\": {}}", false, get_extra, &s.extra_scroll, commit_on)
        });
        if let Some(e) = extra_error {
            ui.text(&PLAIN, &ERROR_TEXT, &e);
        }
    });
    think_card(w, kit, ui);
}

/// 另外认的思考标签（SillyTavern 的 Reasoning Formatting）
fn think_card(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let s = &w.studio;
    card(kit, ui, 3, |ui| {
        title(ui, tr("思考标签"));
        labeled(ui, tr("另外认的思考标签：模型把思考写在正文里时用（写 reasoning 就认 <reasoning>…</reasoning>；think、thinking 总是认）"), |ui| {
            kit.field(ui, 0, &s.think_tag, "reasoning", get_think_tag, commit_on)
        });
    });
}


pub(super) fn flip_native_on(st: &mut Settings) {
    st.media.native.enabled = !st.media.native.enabled;
}

pub(super) fn flip_native_image(st: &mut Settings) {
    st.media.native.image = !st.media.native.image;
}

pub(super) fn flip_native_video(st: &mut Settings) {
    st.media.native.video = !st.media.native.video;
}

pub(super) fn flip_native_audio(st: &mut Settings) {
    st.media.native.audio = !st.media.native.audio;
}

pub(super) fn flip_recog(st: &mut Settings, i: usize) {
    let r = match i {
        0 => &mut st.media.image,
        1 => &mut st.media.video,
        _ => &mut st.media.audio,
    };
    r.enabled = !r.enabled;
}

pub(super) fn media(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let s = &w.studio;
    let st = &w.store.settings;
    let n = &st.media.native;
    card(kit, ui, 0, |ui| {
        kit.switch_row(ui, 0, tr("原生多模态"), tr("聊天模型直接接收附件，不经过其他模型传话。模型本身要支持"), n.enabled, |w, _| Studio::update(&mut w.store, flip_native_on),
        );
        if n.enabled {
            kit.switch_row(ui, 1, tr("接收图片"), "", n.image, |w, _| Studio::update(&mut w.store, flip_native_image));
            kit.switch_row(ui, 2, tr("接收视频"), tr("用 video_url 发送，通义、智谱、豆包等支持"), n.video, |w, _| {
                Studio::update(&mut w.store, flip_native_video)
            });
            kit.switch_row(ui, 3, tr("接收音频"), tr("用 input_audio 发送"), n.audio, |w, _| {
                Studio::update(&mut w.store, flip_native_audio)
            });
            labeled(ui, tr("图片清晰度"), |ui| {
                let details = ["auto", "low", "high"];
                chip_row(kit, ui, details.iter().position(|v| n.detail == *v), |ui| {
                    for (i, v) in details.into_iter().enumerate() {
                        kit.chip(ui, i as u64, v, n.detail == v, move |w, _| {
                            Studio::update(&mut w.store, move |st| st.media.native.detail = v.to_owned())
                        });
                    }
                });
            });
            ui.node(&SPEC, 4, |ui| {
                ui.node(&FIELD_W, 0, |ui| {
                    labeled(ui, tr("图片长边上限（像素，0 不缩）"), |ui| {
                        kit.field(ui, 0, &s.native_edge, "1568", get_native_edge, commit_on)
                    })
                });
                ui.node(&FIELD_W, 1, |ui| {
                    labeled(ui, tr("保留原件的消息数"), |ui| kit.field(ui, 0, &s.native_keep, "4", get_native_keep, commit_on))
                });
                ui.node(&FIELD_W, 2, |ui| {
                    labeled(ui, tr("单个文件上限（MB）"), |ui| kit.field(ui, 0, &s.native_mb, "20", get_native_mb, commit_on))
                });
            });
            hint(ui, tr("更早的附件只发文字说明：每次都带着全部原件，请求会越来越大"));
        }
    });
    let recog = [(tr("识别图片模型"), &st.media.image), (tr("识别视频模型"), &st.media.video), (tr("识别音频模型"), &st.media.audio)];
    for (i, (title_text, r)) in recog.into_iter().enumerate() {
        card(kit, ui, 1 + i as u64, |ui| {
            kit.switch_row(
                ui,
                0,
                title_text,
                tr("先交给这个模型变成文字，再传给聊天模型。原生多模态打开时这类附件不走这里"),
                r.enabled,
                move |w, _| Studio::update(&mut w.store, move |st| flip_recog(st, i)),
            );
            if r.enabled {
                labeled(ui, tr("地址"), |ui| {
                    kit.field(ui, 1, &s.recog[i].url, tr("地址：留空沿用聊天的地址与 Key"), get_recog_url(i), commit_on)
                });
                labeled(ui, "Key", |ui| kit.field(ui, 2, &s.recog[i].key, "Key", get_recog_key(i), commit_on));
                labeled(ui, tr("模型"), |ui| kit.field(ui, 3, &s.recog[i].model, tr("模型名称"), get_recog_model(i), commit_on));
                labeled(ui, tr("要求（留空用默认）"), |ui| {
                    kit.field(ui, 4, &s.recog[i].prompt, recog_hint(i), get_recog_prompt(i), commit_on)
                });
                if i == 2 {
                    let api = r.api;
                    labeled(ui, tr("接口"), |ui| {
                        chip_row(kit, ui, [RecognizeApi::Chat, RecognizeApi::Transcribe].iter().position(|a| *a == api), |ui| {
                            kit.chip(ui, 0, tr("聊天接口"), api == RecognizeApi::Chat, move |w, _| {
                                Studio::update(&mut w.store, move |st| st.media.audio.api = RecognizeApi::Chat)
                            });
                            kit.chip(ui, 1, tr("转写接口 /audio/transcriptions"), api == RecognizeApi::Transcribe, move |w, _| {
                                Studio::update(&mut w.store, move |st| st.media.audio.api = RecognizeApi::Transcribe)
                            });
                        });
                    });
                }
            }
        });
    }
}

pub(super) fn recog_hint(i: usize) -> &'static str {
    match i {
        0 => prompt::VISION_PROMPT,
        1 => prompt::VIDEO_PROMPT,
        _ => prompt::AUDIO_PROMPT,
    }
}


pub(super) fn flip_notify_on(st: &mut Settings) {
    st.notify.enabled = !st.notify.enabled;
    if st.notify.enabled {
        silky_flat::platform::request_notification_permission();
    }
}

pub(super) fn flip_notify_bg(st: &mut Settings) {
    st.notify.background_only = !st.notify.background_only;
}

pub(super) fn flip_notify_preview(st: &mut Settings) {
    st.notify.preview = !st.notify.preview;
}

pub(super) fn output(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let st = &w.store.settings;
    card(kit, ui, 0, |ui| {
        kit.switch_row(ui, 0, tr("AI 回复通知"), tr("回复写完时发一条系统通知"), st.notify.enabled, |w, _| {
            Studio::update(&mut w.store, flip_notify_on)
        });
        kit.switch_row(ui, 1, tr("只在窗口不在前台时通知"), "", st.notify.background_only, |w, _| {
            Studio::update(&mut w.store, flip_notify_bg)
        });
        kit.switch_row(ui, 2, tr("通知里显示回复的开头"), tr("关掉后通知里不出现对话内容"), st.notify.preview, |w, _| Studio::update(&mut w.store, flip_notify_preview));
    });
}
