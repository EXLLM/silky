//! 承载界面的 UIKit 类：`CAMetalLayer` 背板、同时是文字输入客户端的视图，以及它的视图控制器

use std::cell::{Cell, OnceCell, RefCell};

use objc2::rc::{Allocated, Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject};
use objc2::{ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_core_foundation::{CGPoint, CGRect};
use objc2_foundation::{
    NSArray, NSAttributedStringKey, NSComparisonResult, NSDictionary, NSInteger, NSObjectProtocol,
    NSRange, NSSet, NSString,
};
use objc2_quartz_core::CAMetalLayer;
use objc2_ui_kit::{
    NSWritingDirection, UIEvent, UIKeyInput, UIKeyboardType, UIPress, UIPressesEvent,
    UIResponder, UIReturnKeyType, UIStatusBarStyle, UITextAutocapitalizationType,
    UITextAutocorrectionType, UITextInput, UITextInputDelegate, UITextInputStringTokenizer,
    UITextInputTokenizer, UITextInputTraits, UITextLayoutDirection, UITextPosition, UITextRange,
    UITextSelectionRect, UITextSpellCheckingType, UITextStorageDirection, UITouch,
    UITraitCollection, UIView, UIViewController,
};

use super::platform::state;
use super::{input, text_input};
use crate::gestures::TouchAction;
use crate::platform::StatusBarStyle;

// —— 文字位置与范围 ——

define_class!(
    /// 焦点输入框里的一个 UTF-16 偏移
    // SAFETY: UITextPosition 对子类没有要求；没有 Drop
    #[unsafe(super(UITextPosition))]
    #[thread_kind = MainThreadOnly]
    #[ivars = usize]
    pub(crate) struct SilkyTextPosition;

    unsafe impl NSObjectProtocol for SilkyTextPosition {}
);

/// 从 `position` 起 `offset` 个码元处的位置，落在文字外时为 None。UIKit 什么偏移都可能传，相加不能溢出
fn position_at_offset(mtm: MainThreadMarker, position: &UITextPosition, offset: NSInteger) -> Option<Retained<UITextPosition>> {
    let target = (SilkyTextPosition::offset_of(position) as isize).checked_add(offset)?;
    (0..=text_input::len() as isize)
        .contains(&target)
        .then(|| Retained::into_super(SilkyTextPosition::new(mtm, target as usize)))
}

impl SilkyTextPosition {
    pub(crate) fn new(mtm: MainThreadMarker, offset: usize) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(offset);
        // SAFETY: NSObject 的指定初始化方法
        unsafe { msg_send![super(this), init] }
    }

    pub(crate) fn offset(&self) -> usize {
        *self.ivars()
    }

    /// UIKit 交回来的位置的偏移：它们都是这里造的
    pub(crate) fn offset_of(position: &UITextPosition) -> usize {
        position
            .downcast_ref::<SilkyTextPosition>()
            .map_or(0, SilkyTextPosition::offset)
    }
}

define_class!(
    /// 焦点输入框里的一段 UTF-16 范围
    // SAFETY: UITextRange 只要求重写 `start`、`end` 与 `isEmpty`，这里都重写了；没有 Drop
    #[unsafe(super(UITextRange))]
    #[thread_kind = MainThreadOnly]
    #[ivars = (usize, usize)]
    pub(crate) struct SilkyTextRange;

    impl SilkyTextRange {
        #[unsafe(method_id(start))]
        fn start(&self) -> Retained<UITextPosition> {
            Retained::into_super(SilkyTextPosition::new(self.mtm(), self.ivars().0))
        }

        #[unsafe(method_id(end))]
        fn end(&self) -> Retained<UITextPosition> {
            Retained::into_super(SilkyTextPosition::new(self.mtm(), self.ivars().1))
        }

        #[unsafe(method(isEmpty))]
        fn is_empty(&self) -> bool {
            self.ivars().0 == self.ivars().1
        }
    }

    unsafe impl NSObjectProtocol for SilkyTextRange {}
);

impl SilkyTextRange {
    pub(crate) fn new(mtm: MainThreadMarker, range: std::ops::Range<usize>) -> Retained<Self> {
        let (start, end) = (range.start.min(range.end), range.start.max(range.end));
        let this = Self::alloc(mtm).set_ivars((start, end));
        // SAFETY: NSObject 的指定初始化方法
        unsafe { msg_send![super(this), init] }
    }

    pub(crate) fn range_of(range: &UITextRange) -> std::ops::Range<usize> {
        match range.downcast_ref::<SilkyTextRange>() {
            Some(range) => range.ivars().0..range.ivars().1,
            None => {
                let start = SilkyTextPosition::offset_of(&range.start());
                let end = SilkyTextPosition::offset_of(&range.end());
                start.min(end)..start.max(end)
            }
        }
    }
}

// —— 视图 ——

/// 由输入框的 `ImeConfig` 得出的输入特性
#[derive(Clone, Copy)]
pub(crate) struct InputTraits {
    pub(crate) autocorrection: UITextAutocorrectionType,
    pub(crate) autocapitalization: UITextAutocapitalizationType,
    pub(crate) spell_checking: UITextSpellCheckingType,
    pub(crate) return_key: UIReturnKeyType,
}

impl Default for InputTraits {
    fn default() -> Self {
        Self {
            autocorrection: UITextAutocorrectionType::No,
            autocapitalization: UITextAutocapitalizationType::None,
            spell_checking: UITextSpellCheckingType::No,
            return_key: UIReturnKeyType::Default,
        }
    }
}

#[derive(Default)]
pub(crate) struct ViewIvars {
    input_delegate: RefCell<Option<Weak<ProtocolObject<dyn UITextInputDelegate>>>>,
    marked_text_style: RefCell<Option<Retained<NSDictionary<NSAttributedStringKey, AnyObject>>>>,
    tokenizer: OnceCell<Retained<ProtocolObject<dyn UITextInputTokenizer>>>,
    pub(crate) traits: Cell<InputTraits>,
}

define_class!(
    // SAFETY: UIView 只要求重写的布局与响应者方法调用父类实现，每个重写都调了
    #[unsafe(super(UIView, UIResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ViewIvars]
    pub(crate) struct SilkyView;

    impl SilkyView {
        #[unsafe(method(layerClass))]
        fn layer_class() -> &'static AnyClass {
            CAMetalLayer::class()
        }

        #[unsafe(method(layoutSubviews))]
        fn layout_subviews(&self) {
            // SAFETY: 调用父类实现
            let _: () = unsafe { msg_send![super(self), layoutSubviews] };
            if let Some(pane) = state().and_then(|state| state.pane()) {
                pane.view_layout_changed(self);
            }
        }

        #[unsafe(method(didMoveToWindow))]
        fn did_move_to_window(&self) {
            // SAFETY: 调用父类实现
            let _: () = unsafe { msg_send![super(self), didMoveToWindow] };
            // 按屏幕面板的原生分辨率渲染，而不是（有时被降采样的）逻辑缩放
            if let Some(pane) = self.window() {
                let screen = pane.screen();
                self.setContentScaleFactor(screen.nativeScale());
            }
        }

        #[unsafe(method(safeAreaInsetsDidChange))]
        fn safe_area_insets_did_change(&self) {
            // SAFETY: 调用父类实现
            let _: () = unsafe { msg_send![super(self), safeAreaInsetsDidChange] };
            if let Some(pane) = state().and_then(|state| state.pane()) {
                pane.safe_area_changed(self);
            }
        }

        #[unsafe(method(canBecomeFirstResponder))]
        fn can_become_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(touchesBegan:withEvent:))]
        fn touches_began(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            input::touches(self, touches, event, TouchAction::Down);
        }

        #[unsafe(method(touchesMoved:withEvent:))]
        fn touches_moved(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            input::touches(self, touches, event, TouchAction::Move);
        }

        #[unsafe(method(touchesEnded:withEvent:))]
        fn touches_ended(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            input::touches(self, touches, event, TouchAction::Up);
        }

        #[unsafe(method(touchesCancelled:withEvent:))]
        fn touches_cancelled(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            input::touches(self, touches, event, TouchAction::Lost);
        }

        #[unsafe(method(pressesBegan:withEvent:))]
        fn presses_began(&self, presses: &NSSet<UIPress>, event: Option<&UIPressesEvent>) {
            if !input::presses(self.mtm(), presses, true) {
                // SAFETY: 调用父类实现
                let _: () = unsafe { msg_send![super(self), pressesBegan: presses, withEvent: event] };
            }
        }

        #[unsafe(method(pressesEnded:withEvent:))]
        fn presses_ended(&self, presses: &NSSet<UIPress>, event: Option<&UIPressesEvent>) {
            if !input::presses(self.mtm(), presses, false) {
                // SAFETY: 调用父类实现
                let _: () = unsafe { msg_send![super(self), pressesEnded: presses, withEvent: event] };
            }
        }
    }

    unsafe impl NSObjectProtocol for SilkyView {}

    unsafe impl UITextInputTraits for SilkyView {
        #[unsafe(method(autocorrectionType))]
        fn autocorrection_type(&self) -> UITextAutocorrectionType {
            self.ivars().traits.get().autocorrection
        }

        #[unsafe(method(autocapitalizationType))]
        fn autocapitalization_type(&self) -> UITextAutocapitalizationType {
            self.ivars().traits.get().autocapitalization
        }

        #[unsafe(method(spellCheckingType))]
        fn spell_checking_type(&self) -> UITextSpellCheckingType {
            self.ivars().traits.get().spell_checking
        }

        #[unsafe(method(returnKeyType))]
        fn return_key_type(&self) -> UIReturnKeyType {
            self.ivars().traits.get().return_key
        }

        #[unsafe(method(keyboardType))]
        fn keyboard_type(&self) -> UIKeyboardType {
            UIKeyboardType::Default
        }
    }

    unsafe impl UIKeyInput for SilkyView {
        #[unsafe(method(hasText))]
        fn has_text(&self) -> bool {
            text_input::has_text()
        }

        #[unsafe(method(insertText:))]
        fn insert_text(&self, text: &NSString) {
            text_input::insert_text(&text.to_string());
        }

        #[unsafe(method(deleteBackward))]
        fn delete_backward(&self) {
            text_input::delete_backward();
        }
    }

    unsafe impl UITextInput for SilkyView {
        #[unsafe(method_id(textInRange:))]
        fn text_in_range(&self, range: &UITextRange) -> Option<Retained<NSString>> {
            text_input::text(SilkyTextRange::range_of(range)).map(|text| NSString::from_str(&text))
        }

        #[unsafe(method(replaceRange:withText:))]
        fn replace_range_with_text(&self, range: &UITextRange, text: &NSString) {
            text_input::replace(SilkyTextRange::range_of(range), &text.to_string());
        }

        #[unsafe(method_id(selectedTextRange))]
        fn selected_text_range(&self) -> Option<Retained<UITextRange>> {
            text_input::selection().map(|range| Retained::into_super(SilkyTextRange::new(self.mtm(), range)))
        }

        #[unsafe(method(setSelectedTextRange:))]
        fn set_selected_text_range(&self, range: Option<&UITextRange>) {
            if let Some(range) = range {
                text_input::set_selection(SilkyTextRange::range_of(range));
            }
        }

        #[unsafe(method_id(markedTextRange))]
        fn marked_text_range(&self) -> Option<Retained<UITextRange>> {
            text_input::marked_range().map(|range| Retained::into_super(SilkyTextRange::new(self.mtm(), range)))
        }

        #[unsafe(method_id(markedTextStyle))]
        fn marked_text_style(&self) -> Option<Retained<NSDictionary<NSAttributedStringKey, AnyObject>>> {
            self.ivars().marked_text_style.borrow().clone()
        }

        #[unsafe(method(setMarkedTextStyle:))]
        fn set_marked_text_style(&self, style: Option<&NSDictionary<NSAttributedStringKey, AnyObject>>) {
            *self.ivars().marked_text_style.borrow_mut() = style.map(|style| style.retain());
        }

        #[unsafe(method(setMarkedText:selectedRange:))]
        fn set_marked_text(&self, text: Option<&NSString>, selected_range: NSRange) {
            let text = text.map(|text| text.to_string()).unwrap_or_default();
            let selected = selected_range.location..selected_range.location.saturating_add(selected_range.length);
            text_input::set_marked_text(&text, selected);
        }

        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) {
            text_input::unmark();
        }

        #[unsafe(method_id(beginningOfDocument))]
        fn beginning_of_document(&self) -> Retained<UITextPosition> {
            Retained::into_super(SilkyTextPosition::new(self.mtm(), 0))
        }

        #[unsafe(method_id(endOfDocument))]
        fn end_of_document(&self) -> Retained<UITextPosition> {
            Retained::into_super(SilkyTextPosition::new(self.mtm(), text_input::len()))
        }

        #[unsafe(method_id(textRangeFromPosition:toPosition:))]
        fn text_range_from_position(&self, from: &UITextPosition, to: &UITextPosition) -> Option<Retained<UITextRange>> {
            let range = SilkyTextPosition::offset_of(from)..SilkyTextPosition::offset_of(to);
            Some(Retained::into_super(SilkyTextRange::new(self.mtm(), range)))
        }

        #[unsafe(method_id(positionFromPosition:offset:))]
        fn position_from_position(&self, position: &UITextPosition, offset: NSInteger) -> Option<Retained<UITextPosition>> {
            position_at_offset(self.mtm(), position, offset)
        }

        #[unsafe(method_id(positionFromPosition:inDirection:offset:))]
        fn position_from_position_in_direction(
            &self,
            position: &UITextPosition,
            direction: UITextLayoutDirection,
            offset: NSInteger,
        ) -> Option<Retained<UITextPosition>> {
            // 没有行的信息：上下移动按左右处理
            let signed = if direction == UITextLayoutDirection::Left || direction == UITextLayoutDirection::Up {
                offset.checked_neg()
            } else {
                Some(offset)
            };
            signed.and_then(|offset| position_at_offset(self.mtm(), position, offset))
        }

        #[unsafe(method(comparePosition:toPosition:))]
        fn compare_position(&self, position: &UITextPosition, other: &UITextPosition) -> NSComparisonResult {
            match SilkyTextPosition::offset_of(position).cmp(&SilkyTextPosition::offset_of(other)) {
                std::cmp::Ordering::Less => NSComparisonResult::Ascending,
                std::cmp::Ordering::Equal => NSComparisonResult::Same,
                std::cmp::Ordering::Greater => NSComparisonResult::Descending,
            }
        }

        #[unsafe(method(offsetFromPosition:toPosition:))]
        fn offset_from_position(&self, from: &UITextPosition, to: &UITextPosition) -> NSInteger {
            SilkyTextPosition::offset_of(to) as isize - SilkyTextPosition::offset_of(from) as isize
        }

        #[unsafe(method_id(inputDelegate))]
        fn input_delegate(&self) -> Option<Retained<ProtocolObject<dyn UITextInputDelegate>>> {
            self.ivars().input_delegate.borrow().as_ref().and_then(Weak::load)
        }

        #[unsafe(method(setInputDelegate:))]
        fn set_input_delegate(&self, delegate: Option<&ProtocolObject<dyn UITextInputDelegate>>) {
            *self.ivars().input_delegate.borrow_mut() = delegate.map(Weak::from);
        }

        #[unsafe(method_id(tokenizer))]
        fn tokenizer(&self) -> Retained<ProtocolObject<dyn UITextInputTokenizer>> {
            self.ivars()
                .tokenizer
                .get_or_init(|| {
                    let responder: &UIResponder = self;
                    // SAFETY: 视图就是分词器读取的 UITextInput，分词器归视图所有，
                    // 所以视图比分词器里那个不持有的引用活得久
                    let tokenizer = unsafe {
                        UITextInputStringTokenizer::initWithTextInput(UITextInputStringTokenizer::alloc(self.mtm()), responder)
                    };
                    ProtocolObject::from_retained(tokenizer)
                })
                .clone()
        }

        #[unsafe(method_id(positionWithinRange:farthestInDirection:))]
        fn position_within_range(&self, range: &UITextRange, direction: UITextLayoutDirection) -> Option<Retained<UITextPosition>> {
            let range = SilkyTextRange::range_of(range);
            let offset = if direction == UITextLayoutDirection::Left || direction == UITextLayoutDirection::Up {
                range.start
            } else {
                range.end
            };
            Some(Retained::into_super(SilkyTextPosition::new(self.mtm(), offset)))
        }

        #[unsafe(method_id(characterRangeByExtendingPosition:inDirection:))]
        fn character_range_by_extending(&self, position: &UITextPosition, direction: UITextLayoutDirection) -> Option<Retained<UITextRange>> {
            let offset = SilkyTextPosition::offset_of(position);
            let range = if direction == UITextLayoutDirection::Left || direction == UITextLayoutDirection::Up {
                offset.saturating_sub(1)..offset
            } else {
                offset..(offset + 1).min(text_input::len())
            };
            Some(Retained::into_super(SilkyTextRange::new(self.mtm(), range)))
        }

        #[unsafe(method(baseWritingDirectionForPosition:inDirection:))]
        fn base_writing_direction(&self, _position: &UITextPosition, _direction: UITextStorageDirection) -> NSWritingDirection {
            NSWritingDirection::Natural
        }

        #[unsafe(method(setBaseWritingDirection:forRange:))]
        fn set_base_writing_direction(&self, _direction: NSWritingDirection, _range: &UITextRange) {}

        #[unsafe(method(firstRectForRange:))]
        fn first_rect_for_range(&self, range: &UITextRange) -> CGRect {
            text_input::rect_for_range(SilkyTextRange::range_of(range))
        }

        #[unsafe(method(caretRectForPosition:))]
        fn caret_rect_for_position(&self, position: &UITextPosition) -> CGRect {
            let offset = SilkyTextPosition::offset_of(position);
            let mut rect = text_input::rect_for_range(offset..offset);
            rect.size.width = 2.0;
            rect
        }

        #[unsafe(method_id(selectionRectsForRange:))]
        fn selection_rects_for_range(&self, _range: &UITextRange) -> Retained<NSArray<UITextSelectionRect>> {
            // 选区由界面自己画
            NSArray::new()
        }

        #[unsafe(method_id(closestPositionToPoint:))]
        fn closest_position_to_point(&self, point: CGPoint) -> Option<Retained<UITextPosition>> {
            text_input::index_for_point(point)
                .map(|offset| Retained::into_super(SilkyTextPosition::new(self.mtm(), offset)))
        }

        #[unsafe(method_id(closestPositionToPoint:withinRange:))]
        fn closest_position_within_range(&self, point: CGPoint, range: &UITextRange) -> Option<Retained<UITextPosition>> {
            let range = SilkyTextRange::range_of(range);
            text_input::index_for_point(point).map(|offset| {
                // 不用 clamp：UIKit 交回来的区域不保证起点在前，反过来时它会 panic
                let offset = offset.max(range.start).min(range.end);
                Retained::into_super(SilkyTextPosition::new(self.mtm(), offset))
            })
        }

        #[unsafe(method_id(characterRangeAtPoint:))]
        fn character_range_at_point(&self, point: CGPoint) -> Option<Retained<UITextRange>> {
            text_input::index_for_point(point).map(|offset| {
                let end = (offset + 1).min(text_input::len());
                Retained::into_super(SilkyTextRange::new(self.mtm(), offset..end))
            })
        }
    }
);

impl SilkyView {
    pub(crate) fn new(mtm: MainThreadMarker, frame: CGRect) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ViewIvars::default());
        // SAFETY: UIView 的指定初始化方法
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        this.setMultipleTouchEnabled(true);
        this
    }

    pub(crate) fn current_input_delegate(&self) -> Option<Retained<ProtocolObject<dyn UITextInputDelegate>>> {
        self.ivars().input_delegate.borrow().as_ref().and_then(Weak::load)
    }

    pub(crate) fn set_traits(&self, traits: InputTraits) {
        self.ivars().traits.set(traits);
    }
}

// —— 视图控制器 ——

define_class!(
    // SAFETY: UIViewController 只要求重写的响应者方法调用父类实现；没有 Drop
    #[unsafe(super(UIViewController, UIResponder))]
    #[thread_kind = MainThreadOnly]
    pub(crate) struct SilkyViewController;

    impl SilkyViewController {
        #[unsafe(method(preferredStatusBarStyle))]
        fn preferred_status_bar_style(&self) -> UIStatusBarStyle {
            match state().map(|state| state.status_bar_style.get()) {
                Some(StatusBarStyle::DarkContent) => UIStatusBarStyle::DarkContent,
                Some(StatusBarStyle::LightContent) => UIStatusBarStyle::LightContent,
                _ => UIStatusBarStyle::Default,
            }
        }

        /// 系统换了浅色 / 深色（iOS 17 起改用 registerForTraitChanges，这个仍会调用）
        #[unsafe(method(traitCollectionDidChange:))]
        fn trait_collection_did_change(&self, previous: Option<&UITraitCollection>) {
            // SAFETY: 调用父类实现
            let _: () = unsafe { msg_send![super(self), traitCollectionDidChange: previous] };
            if let Some(state) = state() {
                state.trait_changed();
            }
        }

        /// 没有输入框聚焦时由控制器当第一响应者：不弹软键盘也收得到硬件键盘的按键
        #[unsafe(method(canBecomeFirstResponder))]
        fn can_become_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(pressesBegan:withEvent:))]
        fn presses_began(&self, presses: &NSSet<UIPress>, event: Option<&UIPressesEvent>) {
            if !input::presses(self.mtm(), presses, true) {
                // SAFETY: 调用父类实现
                let _: () = unsafe { msg_send![super(self), pressesBegan: presses, withEvent: event] };
            }
        }

        #[unsafe(method(pressesEnded:withEvent:))]
        fn presses_ended(&self, presses: &NSSet<UIPress>, event: Option<&UIPressesEvent>) {
            if !input::presses(self.mtm(), presses, false) {
                // SAFETY: 调用父类实现
                let _: () = unsafe { msg_send![super(self), pressesEnded: presses, withEvent: event] };
            }
        }
    }

    unsafe impl NSObjectProtocol for SilkyViewController {}
);

impl SilkyViewController {
    pub(crate) fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this: Allocated<Self> = Self::alloc(mtm);
        // SAFETY: 没有指定 nib 时 UIViewController 的 `init` 不加载 nib
        unsafe { msg_send![super(this.set_ivars(())), init] }
    }
}
