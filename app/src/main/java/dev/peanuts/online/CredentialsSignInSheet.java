package dev.peanuts.online;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.text.InputType;
import android.view.inputmethod.EditorInfo;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.Toast;

import java.util.Arrays;
import java.util.function.Consumer;

import dev.peanuts.local.LocalPage;
import dev.peanuts.ui.Feel;
import dev.peanuts.ui.PUi;
import dev.peanuts.ui.Toasts;

/**
 * Reusable in-app credentials and optional two-step verification sign-in sheet for any {@link OnlineProvider} that uses
 * identifier/password authentication instead of browser OAuth. Built with {@code dev.peanuts.ui.Sheet}. The password
 * is copied into a {@code char[]}, cleared from the input field immediately, passed once to the {@link Backend}, and
 * zeroed in {@code finally}.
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
        EditText identifier = new EditText(a);
        identifier.setSingleLine(true);
        int idType = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
        if (opts.emailInput) idType |= InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS;
        identifier.setInputType(idType);
        identifier.setImeOptions(EditorInfo.IME_ACTION_NEXT);
        identifier.setHint(opts.identifierHint);
        identifier.setContentDescription(opts.identifierHint);

        EditText pass = new EditText(a);
        pass.setSingleLine(true);
        pass.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        pass.setImeOptions(EditorInfo.IME_ACTION_DONE);
        pass.setHint(OnlineText.PASSWORD);
        pass.setContentDescription(OnlineText.PASSWORD);

        LinearLayout box = new LinearLayout(a);
        box.setOrientation(LinearLayout.VERTICAL);
        box.addView(identifier, PUi.fill());
        PUi.add(box, pass, 10, PUi.fill());
        PUi.add(box, PUi.small(a, OnlineText.SERVER + ": " + provider.hostLabel(a)), 10);

        boolean[] submitted = {false};
        AlertDialog.Builder builder = PUi.sheet(a, OnlineText.signInWith(provider.displayName()), box)
                .setPositiveButton(OnlineText.SIGN_IN, null)
                .setNegativeButton(OnlineText.CANCEL, Feel.confirm((d, w) -> {
                    submitted[0] = true;
                    done.accept(Nextendo.CANCELLED);
                }));
        if (provider.has(OnlineCapability.CUSTOM_SERVER)) {
            builder.setNeutralButton(OnlineText.CUSTOM_SERVER, Feel.confirm((d, w) -> {
                submitted[0] = true;
                SignInPage.customServerSheet(a, provider, () -> show(a, provider, backend, uid, opts, done));
            }));
        }
        AlertDialog d = builder.create();
        d.setOnDismissListener(x -> { if (!submitted[0]) done.accept(Nextendo.CANCELLED); });
        d.setOnShowListener(x -> d.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(Feel.button(v -> {
            String user = identifier.getText().toString().trim();
            int len = pass.getText().length();
            if (user.isEmpty() || len == 0) {
                Feel.refused(a);
                Toasts.makeText(a, OnlineText.CREDENTIALS_WRONG, Toast.LENGTH_LONG).show();
                return;
            }
            char[] pwd = new char[len];
            pass.getText().getChars(0, len, pwd, 0);
            pass.setText("");
            submitted[0] = true;
            d.dismiss();
            Context app = a.getApplicationContext();
            backend.signInCredentials(app, uid, user, pwd, res -> {
                Arrays.fill(pwd, '\0');
                handleResult(a, provider, backend, uid, opts, res, done);
            });
        })));
        LocalPage.keys(d);
        Feel.dialog(d);
        d.show();
    }

    private static void handleResult(Activity a, OnlineProvider provider, Backend backend, String uid,
                                     Options opts, Result res, Consumer<String> done) {
        if (res == null) {
            done.accept(Nextendo.DENIED);
            return;
        }
        if (res.isOk()) {
            done.accept(null);
            return;
        }
        if (res.status == Status.TWO_FACTOR_REQUIRED && opts.supportsTwoFactor) {
            if (a.isFinishing() || a.isDestroyed()) { done.accept(Nextendo.CANCELLED); return; }
            showTwoFactor(a, provider, backend, uid, opts, res.challenge, done);
            return;
        }
        String msg;
        switch (res.status) {
            case CREDENTIALS: msg = OnlineText.CREDENTIALS_WRONG; break;
            case TWO_FACTOR_WRONG: msg = OnlineText.TWO_FACTOR_WRONG; break;
            case RATE_LIMITED: msg = OnlineText.TWO_FACTOR_LOCKED; break;
            case DELETION_PENDING: msg = OnlineText.DELETION_PENDING; break;
            default: msg = null; break;
        }
        if (msg != null && !a.isFinishing() && !a.isDestroyed()) {
            Toasts.makeText(a, msg, Toast.LENGTH_LONG).show();
        }
        if (res.status == Status.RATE_LIMITED) done.accept(Nextendo.WAIT);
        else if (res.status == Status.NETWORK) done.accept(Nextendo.NETWORK);
        else done.accept(Nextendo.DENIED);
    }

    private static void showTwoFactor(Activity a, OnlineProvider provider, Backend backend, String uid,
                                      Options opts, String challenge, Consumer<String> done) {
        EditText code = new EditText(a);
        code.setSingleLine(true);
        code.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        code.setImeOptions(EditorInfo.IME_ACTION_DONE);
        code.setHint(OnlineText.TWO_FACTOR_HINT);
        code.setContentDescription(OnlineText.TWO_FACTOR_TITLE);

        LinearLayout box = new LinearLayout(a);
        box.setOrientation(LinearLayout.VERTICAL);
        box.addView(code, PUi.fill());
        PUi.add(box, PUi.small(a, OnlineText.TWO_FACTOR_HINT), 8);

        boolean[] submitted = {false};
        AlertDialog d = PUi.sheet(a, OnlineText.TWO_FACTOR_TITLE, box)
                .setPositiveButton(OnlineText.VERIFY, null)
                .setNegativeButton(OnlineText.CANCEL, Feel.confirm((dd, w) -> {
                    submitted[0] = true;
                    done.accept(Nextendo.CANCELLED);
                })).create();
        d.setOnDismissListener(x -> { if (!submitted[0]) done.accept(Nextendo.CANCELLED); });
        d.setOnShowListener(x -> d.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(Feel.button(v -> {
            String raw = code.getText().toString().trim();
            if (raw.isEmpty()) {
                Feel.refused(a);
                Toasts.makeText(a, OnlineText.TWO_FACTOR_WRONG, Toast.LENGTH_LONG).show();
                return;
            }
            code.setText("");
            submitted[0] = true;
            d.dismiss();
            backend.signInTwoFactor(a.getApplicationContext(), uid, challenge, raw,
                    res -> handleResult(a, provider, backend, uid, opts, res, done));
        })));
        LocalPage.keys(d);
        Feel.dialog(d);
        d.show();
    }
}
