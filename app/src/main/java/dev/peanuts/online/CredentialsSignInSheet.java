package dev.peanuts.online;

import android.app.Activity;
import android.content.Context;
import android.content.res.Configuration;
import android.graphics.Color;
import android.graphics.drawable.Drawable;
import android.text.InputType;
import android.text.method.PasswordTransformationMethod;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputMethodManager;
import android.widget.EditText;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.util.Arrays;
import java.util.function.Consumer;

import dev.peanuts.app.R;
import dev.peanuts.local.LocalPage;
import dev.peanuts.ui.Feel;
import dev.peanuts.ui.Icons;
import dev.peanuts.ui.PUi;
import dev.peanuts.ui.ThemeParts;

/**
 * Reusable full-page credentials and optional two-step verification sign-in flow for any {@link OnlineProvider} that
 * uses identifier/password authentication instead of browser OAuth. Built on {@link LocalPage} with inline errors,
 * password visibility toggle, busy state, and in-page 2FA transition. The password is copied into a {@code char[]},
 * cleared from the input field immediately, passed once to the {@link Backend}, and zeroed in {@code finally}.
 */
final class CredentialsSignInSheet {
    private CredentialsSignInSheet() {}

    enum Status {
        OK,
        TWO_FACTOR_REQUIRED,
        CREDENTIALS,
        TWO_FACTOR_WRONG,
        RATE_LIMITED,
        DELETION_PENDING,
        NETWORK,
        FAILED
    }

    static final class Result {
        final Status status;
        final String challenge;

        Result(Status status, String challenge) {
            this.status = status;
            this.challenge = challenge;
        }

        static Result ok() { return new Result(Status.OK, null); }
        static Result twoFactor(String challenge) { return new Result(Status.TWO_FACTOR_REQUIRED, challenge); }
        static Result failed() { return new Result(Status.FAILED, null); }
        boolean isOk() { return status == Status.OK; }
    }

    static final class Options {
        final String identifierHint;
        final boolean emailInput;
        final boolean supportsTwoFactor;

        Options(String identifierHint, boolean emailInput, boolean supportsTwoFactor) {
            this.identifierHint = identifierHint == null || identifierHint.isEmpty() ? OnlineText.EMAIL_OR_HANDLE : identifierHint;
            this.emailInput = emailInput;
            this.supportsTwoFactor = supportsTwoFactor;
        }

        static Options defaults() {
            return new Options(OnlineText.EMAIL_OR_HANDLE, true, true);
        }
    }

    interface Backend {
        void signInCredentials(Context app, String uid, String identifier, char[] password, Consumer<Result> done);

        default void signInTwoFactor(Context app, String uid, String challenge, String code, Consumer<Result> done) {
            done.accept(Result.failed());
        }
    }

    static void show(Activity a, OnlineProvider provider, Backend backend, String uid, Consumer<String> done) {
        show(a, provider, backend, uid, Options.defaults(), done);
    }

    static void show(Activity a, OnlineProvider provider, Backend backend, String uid, Options options, Consumer<String> done) {
        Options opts = options == null ? Options.defaults() : options;
        Configuration cf = a.getResources().getConfiguration();
        boolean wide = cf.screenWidthDp >= 600 && cf.screenWidthDp >= cf.screenHeightDp * 1.25f;

        boolean[] finished = {false};
        boolean[] busy = {false};
        boolean[] shown = {false};
        String[] pendingChallenge = {null};

        LocalPage page = new LocalPage(a, OnlineText.signInWith(provider.displayName()), provider.hostLabel(a), false)
                .secondScreen()
                .themed()
                .onBack(() -> {
                    if (!finished[0]) {
                        finished[0] = true;
                        done.accept(Nextendo.CANCELLED);
                    }
                });
        if (wide) page.width(600);

        LinearLayout card = PUi.card(a);
        PUi.add(page.main, card, 8);

        // Header row inside card
        LinearLayout head = PUi.row(a);
        head.setGravity(Gravity.CENTER_VERTICAL);
        TextView tile = PUi.text(a, "", 17, R.color.pn_text, 400);
        tile.setGravity(Gravity.CENTER);
        tile.setBackground(ThemeParts.surface(a, ThemeParts.Part.TILE, PUi.col(a, R.color.pn_tint), PUi.dp(a, 11), 0, 0));
        tile.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        head.addView(tile, new LinearLayout.LayoutParams(PUi.dp(a, 38), PUi.dp(a, 38)));
        Icons.tile(tile, provider.iconName());

        LinearLayout headWords = new LinearLayout(a);
        headWords.setOrientation(LinearLayout.VERTICAL);
        headWords.setPadding(PUi.dp(a, 12), 0, 0, 0);
        TextView titleView = PUi.text(a, provider.displayName(), 17, R.color.pn_text, 700);
        titleView.setAccessibilityHeading(true);
        headWords.addView(titleView);
        TextView hostLabel = PUi.text(a, provider.hostLabel(a), 13, R.color.pn_text_2, 400);
        PUi.add(headWords, hostLabel, 2);
        head.addView(headWords, PUi.weight());
        card.addView(head, PUi.fill());

        // Inline error banner
        LinearLayout errorBox = PUi.row(a);
        errorBox.setGravity(Gravity.CENTER_VERTICAL);
        int errPad = PUi.dp(a, 12);
        errorBox.setPadding(errPad, errPad, errPad, errPad);
        errorBox.setBackground(PUi.round(Color.argb(34, 239, 68, 68), PUi.dp(a, 14), PUi.col(a, R.color.pn_danger), PUi.dp(a, 1)));
        errorBox.setVisibility(View.GONE);
        ImageView warnIcon = new ImageView(a);
        Drawable warn = Icons.get(a, "warning", Icons.Ink.NORMAL);
        if (warn != null) {
            warn = warn.mutate();
            warn.setTint(PUi.col(a, R.color.pn_danger));
            warnIcon.setImageDrawable(warn);
        }
        warnIcon.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        errorBox.addView(warnIcon, new LinearLayout.LayoutParams(PUi.dp(a, 18), PUi.dp(a, 18)));
        TextView errorText = PUi.text(a, "", 13.5f, R.color.pn_danger, 600);
        errorText.setPadding(PUi.dp(a, 10), 0, 0, 0);
        errorBox.addView(errorText, PUi.weight());
        PUi.add(card, errorBox, 14);

        Runnable clearError = () -> {
            errorText.setText("");
            errorBox.setVisibility(View.GONE);
        };
        Consumer<String> showError = msg -> {
            errorText.setText(msg);
            errorBox.setVisibility(View.VISIBLE);
            errorBox.announceForAccessibility(msg);
            Feel.refused(a);
        };

        // Credentials container
        LinearLayout credBox = new LinearLayout(a);
        credBox.setOrientation(LinearLayout.VERTICAL);
        PUi.add(card, credBox, 16);

        credBox.addView(PUi.text(a, opts.identifierHint, 13, R.color.pn_text_2, 600));
        EditText identifier = styledField(a, opts.identifierHint);
        int idType = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
        if (opts.emailInput) idType |= InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS;
        identifier.setInputType(idType);
        identifier.setImeOptions(EditorInfo.IME_ACTION_NEXT);
        PUi.add(credBox, identifier, 6);

        PUi.add(credBox, PUi.text(a, OnlineText.PASSWORD, 13, R.color.pn_text_2, 600), 14);
        LinearLayout passRow = PUi.row(a);
        passRow.setGravity(Gravity.CENTER_VERTICAL);
        passRow.setMinimumHeight(PUi.dp(a, 48));
        passRow.setBackground(inputBg(a));

        EditText pass = new EditText(a);
        pass.setSingleLine(true);
        pass.setBackgroundColor(Color.TRANSPARENT);
        pass.setPadding(PUi.dp(a, 14), PUi.dp(a, 10), PUi.dp(a, 4), PUi.dp(a, 10));
        pass.setTextSize(15);
        pass.setTextColor(PUi.col(a, R.color.pn_text));
        pass.setHintTextColor(PUi.col(a, R.color.pn_text_2));
        pass.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        pass.setTransformationMethod(PasswordTransformationMethod.getInstance());
        pass.setImeOptions(EditorInfo.IME_ACTION_DONE);
        pass.setHint(OnlineText.PASSWORD);
        pass.setContentDescription(OnlineText.PASSWORD);
        passRow.addView(pass, PUi.weight());

        ImageView eye = new ImageView(a);
        int eyePad = PUi.dp(a, 10);
        eye.setPadding(eyePad, eyePad, eyePad, eyePad);
        eye.setScaleType(ImageView.ScaleType.CENTER_INSIDE);
        eye.setFocusable(true);
        eye.setClickable(true);
        eye.setBackground(PUi.ripple(a, PUi.round(Color.TRANSPARENT, PUi.dp(a, 12), 0, 0)));
        eye.setImageDrawable(Icons.get(a, "eye", Icons.Ink.NORMAL));
        eye.setContentDescription(OnlineText.SHOW_PASSWORD);
        eye.setOnClickListener(Feel.button(v -> {
            shown[0] = !shown[0];
            int sel = pass.getSelectionEnd();
            pass.setTransformationMethod(shown[0] ? null : PasswordTransformationMethod.getInstance());
            if (sel >= 0 && sel <= pass.getText().length()) pass.setSelection(sel);
            eye.setImageDrawable(Icons.get(a, shown[0] ? "eye_off" : "eye", Icons.Ink.NORMAL));
            eye.setContentDescription(shown[0] ? OnlineText.HIDE_PASSWORD : OnlineText.SHOW_PASSWORD);
        }));
        passRow.addView(eye, new LinearLayout.LayoutParams(PUi.dp(a, 44), PUi.dp(a, 44)));
        PUi.add(credBox, passRow, 6);

        PUi.add(credBox, PUi.small(a, OnlineText.PASSWORD_NOTE), 10);

        // Two-step verification container
        LinearLayout twoFaBox = new LinearLayout(a);
        twoFaBox.setOrientation(LinearLayout.VERTICAL);
        twoFaBox.setVisibility(View.GONE);
        PUi.add(card, twoFaBox, 16);

        TextView twoFaHeading = PUi.text(a, OnlineText.TWO_FACTOR_TITLE, 16, R.color.pn_text, 700);
        twoFaHeading.setAccessibilityHeading(true);
        twoFaBox.addView(twoFaHeading);
        PUi.add(twoFaBox, PUi.small(a, OnlineText.TWO_FACTOR_HINT), 4);
        EditText code = styledField(a, OnlineText.TWO_FACTOR_HINT);
        code.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        code.setImeOptions(EditorInfo.IME_ACTION_DONE);
        code.setContentDescription(OnlineText.TWO_FACTOR_TITLE);
        PUi.add(twoFaBox, code, 10);

        // Optional Custom server row below card
        PUi.Setting[] serverRowRef = new PUi.Setting[1];
        if (provider.has(OnlineCapability.CUSTOM_SERVER)) {
            PUi.Setting serverRow = new PUi.Setting(a, "", OnlineText.CUSTOM_SERVER, Feel.row(v ->
                    SignInPage.customServerSheet(a, provider, () -> {
                        String h = provider.hostLabel(a);
                        hostLabel.setText(h);
                        serverRowRef[0].value(h);
                    })))
                    .value(provider.hostLabel(a))
                    .chevron(a);
            Icons.tile((TextView) ((LinearLayout) serverRow.view).getChildAt(0), "settings");
            serverRowRef[0] = serverRow;
            PUi.add(page.main, serverRow.view, 12);
        }

        PUi.Action[] signInRef = new PUi.Action[1];
        PUi.Action[] verifyRef = new PUi.Action[1];
        PUi.Action[] backToCredRef = new PUi.Action[1];

        Consumer<Boolean> setBusy = on -> {
            busy[0] = on;
            page.busy(on);
            identifier.setEnabled(!on);
            pass.setEnabled(!on);
            eye.setEnabled(!on);
            code.setEnabled(!on);
            if (signInRef[0] != null) signInRef[0].setEnabled(!on);
            if (verifyRef[0] != null) verifyRef[0].setEnabled(!on);
            if (backToCredRef[0] != null) backToCredRef[0].setEnabled(!on);
            if (serverRowRef[0] != null) serverRowRef[0].view.setEnabled(!on);
        };

        // Shared result handler
        java.util.function.BiConsumer<Result, Boolean> onResult = (res, fromTwoFactor) -> {
            if (finished[0] || a.isFinishing() || a.isDestroyed()) return;
            setBusy.accept(false);
            if (res != null && res.isOk()) {
                finished[0] = true;
                page.close();
                done.accept(null);
                return;
            }
            if (res != null && res.status == Status.TWO_FACTOR_REQUIRED && opts.supportsTwoFactor
                    && res.challenge != null && !res.challenge.isEmpty()) {
                pendingChallenge[0] = res.challenge;
                clearError.run();
                credBox.setVisibility(View.GONE);
                twoFaBox.setVisibility(View.VISIBLE);
                code.requestFocus();
                return;
            }
            Status st = res == null ? Status.FAILED : res.status;
            String msg;
            switch (st) {
                case CREDENTIALS: msg = OnlineText.CREDENTIALS_WRONG; break;
                case TWO_FACTOR_WRONG: msg = OnlineText.TWO_FACTOR_WRONG; break;
                case RATE_LIMITED: msg = OnlineText.TWO_FACTOR_LOCKED; break;
                case DELETION_PENDING: msg = OnlineText.DELETION_PENDING; break;
                case NETWORK: msg = OnlineText.SIGN_IN_NETWORK; break;
                default: msg = OnlineText.SIGN_IN_FAILED; break;
            }
            showError.accept(msg);
            (fromTwoFactor ? code : pass).requestFocus();
        };

        Runnable submitCredentials = () -> {
            if (busy[0] || finished[0]) return;
            String user = identifier.getText().toString().trim();
            int len = pass.getText().length();
            if (user.isEmpty() || len == 0) {
                showError.accept(OnlineText.CREDENTIALS_WRONG);
                (user.isEmpty() ? identifier : pass).requestFocus();
                return;
            }
            char[] pwd = new char[len];
            pass.getText().getChars(0, len, pwd, 0);
            pass.setText("");
            clearError.run();
            hideKeyboard(a, pass);
            setBusy.accept(true);
            Context app = a.getApplicationContext();
            backend.signInCredentials(app, uid, user, pwd, res -> {
                Arrays.fill(pwd, '\0');
                onResult.accept(res, false);
            });
        };

        Runnable submitTwoFactor = () -> {
            if (busy[0] || finished[0]) return;
            String raw = code.getText().toString().trim();
            if (raw.isEmpty()) {
                showError.accept(OnlineText.TWO_FACTOR_WRONG);
                code.requestFocus();
                return;
            }
            code.setText("");
            clearError.run();
            hideKeyboard(a, code);
            setBusy.accept(true);
            backend.signInTwoFactor(a.getApplicationContext(), uid, pendingChallenge[0], raw,
                    res -> onResult.accept(res, true));
        };

        PUi.Action signInBtn = PUi.action(a, 0, OnlineText.SIGN_IN, PUi.Kind.PRIMARY, Feel.button(v -> submitCredentials.run()));
        signInBtn.setMinimumHeight(PUi.dp(a, 50));
        PUi.add(credBox, signInBtn, 16);
        signInRef[0] = signInBtn;

        PUi.Action verifyBtn = PUi.action(a, 0, OnlineText.VERIFY, PUi.Kind.PRIMARY, Feel.button(v -> submitTwoFactor.run()));
        verifyBtn.setMinimumHeight(PUi.dp(a, 50));
        PUi.add(twoFaBox, verifyBtn, 16);
        verifyRef[0] = verifyBtn;

        PUi.Action backToCredBtn = PUi.action(a, 0, OnlineText.BACK, PUi.Kind.TONAL, Feel.button(v -> {
            if (busy[0]) return;
            pendingChallenge[0] = null;
            code.setText("");
            clearError.run();
            twoFaBox.setVisibility(View.GONE);
            credBox.setVisibility(View.VISIBLE);
            pass.requestFocus();
        }));
        backToCredBtn.setMinimumHeight(PUi.dp(a, 48));
        PUi.add(twoFaBox, backToCredBtn, 10);
        backToCredRef[0] = backToCredBtn;

        pass.setOnEditorActionListener((tv, actionId, event) -> {
            if (isSubmitAction(actionId, event)) { submitCredentials.run(); return true; }
            return false;
        });
        code.setOnEditorActionListener((tv, actionId, event) -> {
            if (isSubmitAction(actionId, event)) { submitTwoFactor.run(); return true; }
            return false;
        });

        page.backButton(page.keys);
        page.show(identifier);
    }

    private static Drawable inputBg(Context c) {
        return PUi.round(PUi.col(c, R.color.pn_tint), PUi.dp(c, 14), PUi.col(c, R.color.pn_card_stroke), PUi.dp(c, 1));
    }

    private static EditText styledField(Context c, String hint) {
        EditText f = new EditText(c);
        f.setSingleLine(true);
        f.setMinimumHeight(PUi.dp(c, 48));
        f.setPadding(PUi.dp(c, 14), PUi.dp(c, 10), PUi.dp(c, 14), PUi.dp(c, 10));
        f.setTextSize(15);
        f.setTextColor(PUi.col(c, R.color.pn_text));
        f.setHintTextColor(PUi.col(c, R.color.pn_text_2));
        f.setBackground(inputBg(c));
        f.setHint(hint);
        f.setContentDescription(hint);
        return f;
    }

    private static boolean isSubmitAction(int actionId, KeyEvent event) {
        if (actionId == EditorInfo.IME_ACTION_DONE || actionId == EditorInfo.IME_ACTION_GO || actionId == EditorInfo.IME_ACTION_SEND) {
            return true;
        }
        return event != null && event.getKeyCode() == KeyEvent.KEYCODE_ENTER && event.getAction() == KeyEvent.ACTION_DOWN;
    }

    private static void hideKeyboard(Activity a, View v) {
        try {
            InputMethodManager imm = a.getSystemService(InputMethodManager.class);
            if (imm != null && v != null) imm.hideSoftInputFromWindow(v.getWindowToken(), 0);
        } catch (RuntimeException ignored) { /* best effort */ }
    }
}
