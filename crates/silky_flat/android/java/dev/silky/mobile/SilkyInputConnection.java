package dev.silky.mobile;

import android.os.Bundle;
import android.os.Handler;
import android.text.TextUtils;
import android.view.KeyEvent;
import android.view.View;
import android.view.inputmethod.CompletionInfo;
import android.view.inputmethod.CorrectionInfo;
import android.view.inputmethod.ExtractedText;
import android.view.inputmethod.ExtractedTextRequest;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputContentInfo;
import android.view.inputmethod.SurroundingText;

/**
 * Forwards every editing command of the input method to the focused silky_flat text
 * input. The element's text is the editor buffer; nothing is mirrored here.
 *
 * This implements InputConnection directly rather than extending
 * BaseInputConnection: the latter answers newer queries (getSurroundingText,
 * takeSnapshot, replaceText) from a hidden Editable of its own, which input
 * methods then see as the real, always-empty, text.
 */
final class SilkyInputConnection implements InputConnection {
    private final View view;
    private int batchDepth;

    SilkyInputConnection(View view) {
        this.view = view;
    }

    private static int[] state() {
        return SilkyNative.imeGetState();
    }

    private static String text(int start, int end) {
        String text = SilkyNative.imeGetText(start, end);
        return text != null ? text : "";
    }

    // Input methods are third-party apps and pass arbitrary lengths, such as
    // Integer.MAX_VALUE for "everything"; plain int arithmetic would wrap around
    // and ask for the wrong text.

    /** {@code offset - length}, no lower than 0. */
    private static int before(int offset, long length) {
        return (int) Math.max(0, offset - Math.max(0, length));
    }

    /** {@code offset + length}, no higher than {@code limit}. */
    private static int after(int offset, long length, int limit) {
        return (int) Math.min(limit, offset + Math.max(0, length));
    }

    private static String string(CharSequence text) {
        return text != null ? text.toString() : "";
    }

    // ---- Queries ----

    @Override
    public CharSequence getTextBeforeCursor(int length, int flags) {
        int[] state = state();
        if (state == null) {
            return null;
        }
        return text(before(state[0], length), state[0]);
    }

    @Override
    public CharSequence getTextAfterCursor(int length, int flags) {
        int[] state = state();
        if (state == null) {
            return null;
        }
        return text(state[1], after(state[1], length, state[4]));
    }

    @Override
    public CharSequence getSelectedText(int flags) {
        int[] state = state();
        if (state == null || state[0] == state[1]) {
            return null;
        }
        return text(state[0], state[1]);
    }

    @Override
    public SurroundingText getSurroundingText(int beforeLength, int afterLength, int flags) {
        int[] state = state();
        if (state == null) {
            return null;
        }
        int start = before(state[0], beforeLength);
        int end = after(state[1], afterLength, state[4]);
        return new SurroundingText(text(start, end), state[0] - start, state[1] - start, start);
    }

    @Override
    public int getCursorCapsMode(int requestedModes) {
        CharSequence before = getTextBeforeCursor(64, 0);
        if (before == null) {
            return 0;
        }
        return TextUtils.getCapsMode(before, before.length(), requestedModes);
    }

    @Override
    public ExtractedText getExtractedText(ExtractedTextRequest request, int flags) {
        int[] state = state();
        if (state == null) {
            return null;
        }
        ExtractedText extracted = new ExtractedText();
        extracted.text = text(0, state[4]);
        extracted.startOffset = 0;
        extracted.partialStartOffset = -1;
        extracted.partialEndOffset = -1;
        extracted.selectionStart = state[0];
        extracted.selectionEnd = state[1];
        return extracted;
    }

    // ---- Edits ----

    @Override
    public boolean commitText(CharSequence text, int newCursorPosition) {
        SilkyNative.imeCommitText(string(text), newCursorPosition);
        return true;
    }

    @Override
    public boolean setComposingText(CharSequence text, int newCursorPosition) {
        SilkyNative.imeSetComposingText(string(text), newCursorPosition);
        return true;
    }

    @Override
    public boolean setComposingRegion(int start, int end) {
        SilkyNative.imeSetComposingRegion(start, end);
        return true;
    }

    @Override
    public boolean finishComposingText() {
        SilkyNative.imeFinishComposingText();
        return true;
    }

    @Override
    public boolean deleteSurroundingText(int beforeLength, int afterLength) {
        SilkyNative.imeDeleteSurroundingText(beforeLength, afterLength);
        return true;
    }

    @Override
    public boolean deleteSurroundingTextInCodePoints(int beforeLength, int afterLength) {
        int[] state = state();
        if (state == null) {
            return false;
        }
        int before = 0;
        if (beforeLength > 0) {
            String text = text(before(state[0], 2L * beforeLength), state[0]);
            int i = text.length();
            for (int points = 0; points < beforeLength && i > 0; points++) {
                i--;
                if (i > 0 && Character.isLowSurrogate(text.charAt(i)) && Character.isHighSurrogate(text.charAt(i - 1))) {
                    i--;
                }
            }
            before = text.length() - i;
        }
        int after = 0;
        if (afterLength > 0) {
            String text = text(state[1], after(state[1], 2L * afterLength, state[4]));
            for (int points = 0; points < afterLength && after < text.length(); points++) {
                after++;
                if (after < text.length() && Character.isHighSurrogate(text.charAt(after - 1))
                        && Character.isLowSurrogate(text.charAt(after))) {
                    after++;
                }
            }
        }
        SilkyNative.imeDeleteSurroundingText(before, after);
        return true;
    }

    @Override
    public boolean setSelection(int start, int end) {
        SilkyNative.imeSetSelection(start, end);
        return true;
    }

    @Override
    public boolean replaceText(int start, int end, CharSequence text, int newCursorPosition,
                               android.view.inputmethod.TextAttribute textAttribute) {
        beginBatchEdit();
        finishComposingText();
        setSelection(start, end);
        commitText(text, newCursorPosition);
        endBatchEdit();
        return true;
    }

    @Override
    public boolean commitCompletion(CompletionInfo text) {
        return false;
    }

    @Override
    public boolean commitCorrection(CorrectionInfo correctionInfo) {
        return true;
    }

    @Override
    public boolean commitContent(InputContentInfo inputContentInfo, int flags, Bundle opts) {
        return false;
    }

    // ---- Batches, actions, keys ----

    @Override
    public boolean beginBatchEdit() {
        batchDepth++;
        SilkyNative.imeBeginBatchEdit();
        return true;
    }

    @Override
    public boolean endBatchEdit() {
        if (batchDepth > 0) {
            batchDepth--;
            SilkyNative.imeEndBatchEdit();
        }
        return batchDepth > 0;
    }

    @Override
    public boolean performEditorAction(int actionCode) {
        SilkyNative.imePerformEditorAction(actionCode);
        return true;
    }

    @Override
    public boolean performContextMenuAction(int id) {
        return SilkyNative.imePerformContextMenuAction(id);
    }

    @Override
    public boolean sendKeyEvent(KeyEvent event) {
        // Input methods send keys like DEL and ENTER this way; deliver them as
        // if they came from a keyboard.
        view.dispatchKeyEvent(event);
        return true;
    }

    @Override
    public boolean clearMetaKeyStates(int states) {
        return true;
    }

    @Override
    public boolean reportFullscreenMode(boolean enabled) {
        return true;
    }

    @Override
    public boolean performPrivateCommand(String action, Bundle data) {
        return false;
    }

    @Override
    public boolean requestCursorUpdates(int cursorUpdateMode) {
        return false;
    }

    @Override
    public Handler getHandler() {
        return null;
    }

    @Override
    public void closeConnection() {
        while (batchDepth > 0) {
            batchDepth--;
            SilkyNative.imeEndBatchEdit();
        }
        // As in BaseInputConnection, a composition ends with the session that
        // started it; its text stays.
        SilkyNative.imeFinishComposingText();
    }
}
