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
 * In-app sign-in sheet for OpenPak (email or handle, password, and optional two-step code). Built with
 * {@code dev.peanuts.ui.Sheet}. The password is copied into a {@code char[]}, immediately cleared from the input field,
 * sent once over HTTPS (or loopback for local tests), and zeroed in {@code finally}.
 */
final class OpenPakSignInSheet {
    private OpenPakSignInSheet() {}

    static void show(Activity a, OpenPakProvider provider, String uid, Consumer<String> done) {
        EditText email = new EditText(a);
        email.setSingleLine(true);
        email.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        email.setImeOptions(EditorInfo.IME_ACTION_NEXT);
        email.setHint(OnlineText.EMAIL_OR_HANDLE);
        email.setContentDescription(OnlineText.EMAIL_OR_HANDLE);

        EditText pass = new EditText(a);
        pass.setSingleLine(true);
        pass.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        pass.setImeOptions(EditorInfo.IME_ACTION_DONE);
        pass.setHint(OnlineText.PASSWORD);
        pass.setContentDescription(OnlineText.PASSWORD);

        LinearLayout box = new LinearLayout(a);
        box.setOrientation(LinearLayout.VERTICAL);
        box.addView(email, PUi.fill());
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
                SignInPage.customServerSheet(a, provider, () -> show(a, provider, uid, done));
            }));
        }
        AlertDialog d = builder.create();
        d.setOnDismissListener(x -> { if (!submitted[0]) done.accept(Nextendo.CANCELLED); });
        d.setOnShowListener(x -> d.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(Feel.button(v -> {
            String user = email.getText().toString().trim();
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
            provider.signInCredentials(app, uid, user, pwd, res -> {
                Arrays.fill(pwd, '\0');
                handleResult(a, provider, uid, res, done);
            });
        })));
        LocalPage.keys(d);
        Feel.dialog(d);
        d.show();
    }

    private static void handleResult(Activity a, OpenPakProvider provider, String uid, OpenPakAccount.SignInResult res, Consumer<String> done) {
        if (res.ok()) {
            done.accept(null);
            return;
        }
        if (res.status == OpenPakAccount.SignInStatus.TWO_FACTOR_REQUIRED) {
            if (a.isFinishing() || a.isDestroyed()) { done.accept(Nextendo.CANCELLED); return; }
            showTwoFactor(a, provider, uid, res.challenge, done);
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
        if (res.status == OpenPakAccount.SignInStatus.RATE_LIMITED) done.accept(Nextendo.WAIT);
        else if (res.status == OpenPakAccount.SignInStatus.NETWORK) done.accept(Nextendo.NETWORK);
        else done.accept(Nextendo.DENIED);
    }

    private static void showTwoFactor(Activity a, OpenPakProvider provider, String uid, String challenge, Consumer<String> done) {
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
            provider.signInTwoFactor(a.getApplicationContext(), uid, challenge, raw, res -> handleResult(a, provider, uid, res, done));
        })));
        LocalPage.keys(d);
        Feel.dialog(d);
        d.show();
    }
}
