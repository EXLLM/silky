//! 输入框的取数：各自从 Studio 里把 Edit 取出来。

use silky_flat::Edit;

use crate::view::World;

pub(super) fn get_name(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.name)
}
pub(super) fn get_keys(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.keys)
}
pub(super) fn get_preset_name(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.preset_name)
}
pub(super) fn get_depth(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.depth)
}
pub(super) fn get_desc(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.desc)
}
pub(super) fn get_body(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.body)
}
pub(super) fn get_prompt_area(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.prompt_area)
}
pub(super) fn get_greeting(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.greeting)
}
pub(super) fn get_note(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.note)
}
pub(super) fn get_keys2(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.keys2)
}
pub(super) fn get_chance(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.chance)
}
/// 第 i 条备选开场白的框
pub(super) fn get_alt(i: usize) -> impl for<'x> Fn(&'x mut World) -> Option<&'x mut Edit> + Copy + 'static {
    move |w| w.studio.alts.get_mut(i).map(|a| &mut a.0)
}
pub(super) fn get_voice(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.voice)
}
pub(super) fn get_max_run(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.max_run)
}
pub(super) fn get_user_name(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.user_name)
}
pub(super) fn get_note_text(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.note_text)
}
pub(super) fn get_note_every(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.note_every)
}
pub(super) fn get_user_info(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.user_info)
}
pub(super) fn get_api_url(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.api_url)
}
pub(super) fn get_api_key(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.api_key)
}
pub(super) fn get_api_model(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.api_model)
}
pub(super) fn get_extra(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.extra)
}
pub(super) fn get_summary_every(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.summary_every)
}
pub(super) fn get_summary_project(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.summary_project)
}
pub(super) fn get_summary_keep(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.summary_keep)
}
pub(super) fn get_summary_model(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.summary_model)
}
pub(super) fn get_message_max(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.message_max)
}
pub(super) fn get_message_kb(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.message_kb)
}
pub(super) fn get_input_kb(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.input_kb)
}
pub(super) fn get_context_kb(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.context_kb)
}
pub(super) fn get_native_edge(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.native_edge)
}
pub(super) fn get_native_keep(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.native_keep)
}
pub(super) fn get_native_mb(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.native_mb)
}

/// 第 i 个模型参数的输入框
pub(super) fn get_param(i: usize) -> impl for<'x> Fn(&'x mut World) -> Option<&'x mut Edit> + Copy + 'static {
    move |w: &mut World| w.studio.params.get_mut(i)
}

pub(super) fn get_recog_url(i: usize) -> impl for<'x> Fn(&'x mut World) -> Option<&'x mut Edit> + Copy + 'static {
    move |w: &mut World| Some(&mut w.studio.recog[i].url)
}
pub(super) fn get_recog_key(i: usize) -> impl for<'x> Fn(&'x mut World) -> Option<&'x mut Edit> + Copy + 'static {
    move |w: &mut World| Some(&mut w.studio.recog[i].key)
}
pub(super) fn get_recog_model(i: usize) -> impl for<'x> Fn(&'x mut World) -> Option<&'x mut Edit> + Copy + 'static {
    move |w: &mut World| Some(&mut w.studio.recog[i].model)
}
pub(super) fn get_recog_prompt(i: usize) -> impl for<'x> Fn(&'x mut World) -> Option<&'x mut Edit> + Copy + 'static {
    move |w: &mut World| Some(&mut w.studio.recog[i].prompt)
}
/// 世界树节点的第 i 个数字框（扫描深度、粘滞、冷却、延迟、分组权重）
pub(super) fn get_wnum(i: usize) -> impl for<'x> Fn(&'x mut World) -> Option<&'x mut Edit> + Copy + 'static {
    move |w| w.studio.wnum.get_mut(i)
}
/// 世界树设置的第 i 个数字框（扫描深度、递归轮数、预算）
pub(super) fn get_wopt(i: usize) -> impl for<'x> Fn(&'x mut World) -> Option<&'x mut Edit> + Copy + 'static {
    move |w| w.studio.wopt.get_mut(i)
}
pub(super) fn get_wgroup(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.wgroup)
}
/// 角色卡的第 i 个资料框（作者、版本、标签、多爱说话）
pub(super) fn get_cmeta(i: usize) -> impl for<'x> Fn(&'x mut World) -> Option<&'x mut Edit> + Copy + 'static {
    move |w| w.studio.cmeta.get_mut(i)
}
pub(super) fn get_cnotes(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.cnotes)
}
pub(super) fn get_think_tag(w: &mut World) -> Option<&mut Edit> {
    Some(&mut w.studio.think_tag)
}
