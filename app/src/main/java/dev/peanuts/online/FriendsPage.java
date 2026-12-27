package dev.peanuts.online;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.graphics.drawable.GradientDrawable;
import android.text.InputType;
import android.util.Log;
import android.view.Gravity;
import android.view.View;
import android.view.inputmethod.EditorInfo;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;
import android.widget.Toast;

import java.util.Collections;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.function.Consumer;
import java.util.function.Supplier;

import dev.peanuts.app.R;
import dev.peanuts.local.LocalPage;
import dev.peanuts.ui.Feel;
import dev.peanuts.ui.Icons;
import dev.peanuts.ui.PUi;
import dev.peanuts.ui.Sheet;
import dev.peanuts.ui.ThemeParts;
import dev.peanuts.ui.Toasts;

/**
 * Provider-neutral friends page. Shows blocked users, block action, and recent-player favorite ordering only when
 * the active {@link OnlineProvider} declares those capabilities.
 */
final class FriendsPage {
    private FriendsPage() {}

    static final String TAG = "peanuts-online";
    static final NextendoAccount.Answer BROKE = new NextendoAccount.Answer(NextendoAccount.Outcome.REFUSED, null, null);
    private static java.lang.ref.WeakReference<AlertDialog> open = new java.lang.ref.WeakReference<>(null);

    static void open(Activity a, OnlineProvider provider, String uid, String userName) {
        LocalPage p = new LocalPage(a, OnlineText.FRIENDS, userName, false).themed();
        LinearLayout body = new LinearLayout(a);
        body.setOrientation(LinearLayout.VERTICAL);
        PUi.add(p.main, body, 4);
        Runnable[] again = new Runnable[1];
        again[0] = () -> load(a, provider, body, uid, again[0]);
        again[0].run();
        p.show(null);
    }

    private static void load(Activity a, OnlineProvider provider, LinearLayout body, String uid, Runnable again) {
        Context app = a.getApplicationContext();
        read(a, provider, body, uid, again, "pn-online-friends", () -> {
            NextendoAccount.Answer l = provider.friendsLists(app, uid);
            if (!l.ok()) return () -> trouble(a, provider, body, uid, l, again);
            NextendoFriends.Lists lists = NextendoFriends.lists(l.reply.json);
            List<NextendoFriends.Person> blocked = Collections.emptyList();
            if (provider.has(OnlineCapability.BLOCK_LIST)) {
                NextendoAccount.Answer b = provider.friendsBlocked(app, uid);
                if (b.ok()) blocked = NextendoFriends.blocked(b.reply.json);
            }
            Map<Long, Long> seen = Collections.emptyMap();
            if (provider.has(OnlineCapability.RECENT_PLAYERS)) {
                NextendoAccount.Answer rp = provider.friendsRecent(app, uid);
                if (rp.ok()) seen = NextendoFriends.seenAt(NextendoFriends.recent(rp.reply.json));
            }
            List<NextendoFriends.Person> finalBlocked = blocked;
            Map<Long, Long> finalSeen = seen;
            return () -> lay(a, provider, body, uid, lists, finalBlocked, finalSeen, again);
        });
    }

    static void read(Activity a, OnlineProvider provider, LinearLayout body, String uid, Runnable again, String name, Supplier<Runnable> work) {
        ring(a, body);
        new Thread(() -> {
            Runnable lay;
            try { lay = work.get(); }
            catch (RuntimeException e) {
                Log.w(TAG, name + ": " + e.getClass().getSimpleName());
                lay = () -> trouble(a, provider, body, uid, BROKE, again);
            }
            Runnable then = lay;
            a.runOnUiThread(() -> {
                if (a.isFinishing() || a.isDestroyed()) return;
                body.removeAllViews();
                then.run();
            });
        }, name).start();
    }

    private static void ring(Activity a, LinearLayout body) {
        body.removeAllViews();
        ProgressBar ring = PUi.progress(a);
        ring.setIndeterminate(true);
        body.addView(ring, PUi.wrap());
    }

    private static void keepFocus(LinearLayout body) {
        View v = body.findFocus();
        while (v != null && v != body && !(v.getTag() instanceof Long)) v = v.getParent() instanceof View ? (View) v.getParent() : null;
        body.setTag(v != null && v != body ? v.getTag() : null);
    }

    static void trouble(Activity a, OnlineProvider provider, LinearLayout body, String uid, NextendoAccount.Answer r, Runnable again) {
        Log.i(TAG, "friends (" + provider.id() + "): " + r.outcome);
        LinearLayout card = PUi.card(a);
        boolean scope = r.outcome == NextendoAccount.Outcome.NOT_GRANTED;
        boolean signIn = scope || r.outcome == NextendoAccount.Outcome.SIGN_IN_AGAIN;
        if (scope) card.addView(PUi.text(a, OnlineText.NEEDS_SIGN_IN, 17, R.color.pn_text, 700));
        String pName = provider.displayName();
        String text = scope ? OnlineText.needsSignInText(pName)
                : signIn ? OnlineText.signInRanOut(pName)
                : OnlineText.trouble(pName, r.outcome.name(), r.code(), NextendoText.TROUBLE_LIST);
        PUi.add(card, PUi.body(a, text), scope ? 6 : 0);
        boolean running = signIn && OnlineAccount.signingIn(provider, uid);
        View out = PUi.button(a, running ? OnlineText.CANCEL : signIn ? OnlineText.SIGN_IN_AGAIN : OnlineText.TRY_AGAIN, PUi.Kind.PRIMARY, Feel.button(v -> {
            if (running) { provider.cancelSignIn(); return; }
            if (!signIn) { again.run(); return; }
            signInAgain(a, provider, uid, () -> { if (!a.isFinishing() && !a.isDestroyed()) again.run(); });
        }));
        PUi.add(card, out, 12);
        PUi.add(body, card, 0);
        out.requestFocus();
    }

    private static android.widget.ListAdapter menu(Context c, String[] words, String[] icons) {
        return new android.widget.BaseAdapter() {
            @Override public int getCount() { return words.length; }
            @Override public Object getItem(int i) { return words[i]; }
            @Override public long getItemId(int i) { return i; }
            @Override public View getView(int i, View old, android.view.ViewGroup parent) {
                LinearLayout r = PUi.row(c);
                r.setGravity(Gravity.CENTER_VERTICAL);
                r.setMinimumHeight(PUi.dp(c, 52));
                r.setPadding(PUi.dp(c, 24), PUi.dp(c, 8), PUi.dp(c, 24), PUi.dp(c, 8));
                android.widget.ImageView ic = new android.widget.ImageView(c);
                ic.setImageDrawable(Icons.get(c, icons[i], Icons.Ink.NORMAL));
                ic.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
                r.addView(ic, new LinearLayout.LayoutParams(PUi.dp(c, 24), PUi.dp(c, 24)));
                TextView t = PUi.text(c, words[i], 16, R.color.pn_text, 500);
                LinearLayout.LayoutParams tl = PUi.weight();
                tl.leftMargin = PUi.dp(c, 16);
                r.addView(t, tl);
                return r;
            }
        };
    }

    private static void signInAgain(Activity a, OnlineProvider provider, String uid, Runnable again) {
        List<dev.peanuts.users.UsersPort.User> all = dev.peanuts.users.UsersPort.list(a);
        for (int i = 0; i < all.size(); i++) {
            if (all.get(i).uid.equals(uid)) { OnlineAccount.connect(a, provider, all.get(i), i, null, again); return; }
        }
    }

    private static void show(AlertDialog d) {
        AlertDialog o = open.get();
        if (o != null && o.isShowing()) return;
        open = new java.lang.ref.WeakReference<>(d);
        Feel.dialog(d);
        d.show();
    }

    private static void lay(Activity a, OnlineProvider provider, LinearLayout body, String uid, NextendoFriends.Lists l, List<NextendoFriends.Person> blocked, Map<Long, Long> seen, Runnable again) {
        Context app = a.getApplicationContext();
        String pName = provider.displayName();
        LinearLayout top = PUi.row(a);
        top.setGravity(Gravity.CENTER_VERTICAL);
        String mine = provider.friendCode(a, uid);
        top.addView(PUi.small(a, mine == null ? "" : NextendoText.yourCode(mine)), PUi.weight());
        View add = PUi.button(a, OnlineText.ADD_FRIEND, PUi.Kind.PRIMARY, Feel.button(v -> addFriend(a, provider, body, uid, again)));
        top.addView(add, PUi.wrap());
        PUi.add(body, top, 0);

        if (!l.requests.isEmpty()) {
            PUi.add(body, PUi.section(a, OnlineText.FRIENDS_REQUESTS), 18);
            LinearLayout card = PUi.listCard(a);
            for (NextendoFriends.Person x : l.requests) {
                LinearLayout r = row(a, x, OnlineText.WANTS_TO_BE_FRIENDS);
                r.setTag(x.pid);
                String n = x.shown();
                r.addView(PUi.button(a, OnlineText.ACCEPT, PUi.Kind.PRIMARY, Feel.button(v -> onConfirm(a, provider, body, NextendoText.acceptTitle(n), null, OnlineText.ACCEPT, false,
                        () -> provider.friendsAct(app, uid, NextendoFriends.ACCEPT, x.pid, new Confirmed(NextendoFriends.ACCEPT, x.pid, null)), again))), PUi.wrap());
                LinearLayout.LayoutParams dl = PUi.wrap();
                dl.leftMargin = PUi.dp(a, 8);
                r.addView(PUi.button(a, OnlineText.DECLINE, PUi.Kind.TONAL, Feel.button(v -> onConfirm(a, provider, body, NextendoText.declineTitle(n), null, OnlineText.DECLINE, true,
                        () -> provider.friendsAct(app, uid, NextendoFriends.DECLINE, x.pid, new Confirmed(NextendoFriends.DECLINE, x.pid, null)), again))), dl);
                card.addView(r, PUi.fill());
            }
            PUi.add(body, card, 6);
        }

        PUi.add(body, PUi.section(a, OnlineText.FRIENDS), 18);
        if (l.friends.isEmpty()) PUi.add(body, PUi.body(a, OnlineText.noFriends(pName)), 6);
        else {
            LinearLayout card = PUi.listCard(a);
            for (NextendoFriends.Person x : NextendoFriends.ordered(l.friends, seen)) {
                LinearLayout r = row(a, x, line(x));
                r.setTag(x.pid);
                r.setFocusable(true);
                r.setClickable(true);
                r.setBackground(ThemeParts.pressable(a, ThemeParts.Part.ROW, android.graphics.Color.TRANSPARENT, PUi.dp(a, 14), 0, 0));
                r.setOnClickListener(Feel.row(v -> friend(a, provider, body, uid, x, again)));
                card.addView(r, PUi.fill());
            }
            PUi.add(body, card, 6);
            if (l.cut) PUi.add(body, PUi.small(a, OnlineText.listCut(pName)), 6);
        }

        if (!l.sent.isEmpty()) {
            PUi.add(body, PUi.section(a, OnlineText.FRIENDS_SENT), 18);
            LinearLayout card = PUi.listCard(a);
            for (NextendoFriends.Person x : l.sent) card.addView(row(a, x, OnlineText.WAITING_FOR_ANSWER), PUi.fill());
            PUi.add(body, card, 6);
        }

        if (provider.has(OnlineCapability.BLOCK_LIST) && !blocked.isEmpty()) {
            PUi.add(body, PUi.section(a, OnlineText.FRIENDS_BLOCKED), 18);
            LinearLayout card = PUi.listCard(a);
            for (NextendoFriends.Person x : blocked) {
                LinearLayout r = row(a, x, null);
                r.setTag(x.pid);
                String n = x.shown();
                r.addView(PUi.button(a, OnlineText.UNBLOCK, PUi.Kind.TONAL, Feel.button(v -> onConfirm(a, provider, body, NextendoText.unblockTitle(n), null, OnlineText.UNBLOCK, false,
                        () -> provider.friendsAct(app, uid, NextendoFriends.UNBLOCK, x.pid, new Confirmed(NextendoFriends.UNBLOCK, x.pid, null)), again))), PUi.wrap());
                card.addView(r, PUi.fill());
            }
            PUi.add(body, card, 6);
        }
        Object kept = body.getTag();
        body.setTag(null);
        View back = kept == null ? null : body.findViewWithTag(kept);
        if (back == null || !back.requestFocus()) add.requestFocus();
    }

    private static void friend(Activity a, OnlineProvider provider, LinearLayout body, String uid, NextendoFriends.Person x, Runnable again) {
        Context app = a.getApplicationContext();
        String n = x.shown(), pName = provider.displayName();
        boolean canBlock = provider.has(OnlineCapability.BLOCK_LIST);
        boolean canFav = provider.has(OnlineCapability.FAVORITE_FRIENDS);
        if (!canBlock && !canFav) {
            onConfirm(a, provider, body, NextendoText.removeTitle(n), OnlineText.removeText(pName, n), OnlineText.REMOVE_FRIEND, true,
                    () -> provider.friendsAct(app, uid, NextendoFriends.REMOVE, x.pid, new Confirmed(NextendoFriends.REMOVE, x.pid, null)), again);
            return;
        }
        boolean fav = !x.favorite;
        String[] items = {fav ? OnlineText.MAKE_FAVORITE : OnlineText.NOT_FAVORITE, OnlineText.REMOVE_FRIEND, OnlineText.BLOCK};
        String[] icons = {fav ? "star" : "star_off", "trash", "block"};
        String[] shownItems;
        String[] shownIcons;
        if (canFav && canBlock) {
            shownItems = items;
            shownIcons = icons;
        } else if (canFav) {
            shownItems = new String[]{items[0], items[1]};
            shownIcons = new String[]{icons[0], icons[1]};
        } else {
            shownItems = new String[]{items[1], items[2]};
            shownIcons = new String[]{icons[1], icons[2]};
        }
        AlertDialog d = new Sheet(a).setTitle(n).setAdapter(menu(a, shownItems, shownIcons), (dd, w) -> {
            Feel.picked(dd);
            dd.dismiss();
            int choice = canFav ? w : w + 1;
            if (choice == 0) onConfirm(a, provider, body, NextendoText.favoriteTitle(n, fav), null, items[0], false,
                    () -> provider.friendsFavorite(app, uid, x.pid, fav, new Confirmed(NextendoFriends.FAVORITE, x.pid, fav)), again);
            else if (choice == 1) onConfirm(a, provider, body, NextendoText.removeTitle(n), OnlineText.removeText(pName, n), OnlineText.REMOVE_FRIEND, true,
                    () -> provider.friendsAct(app, uid, NextendoFriends.REMOVE, x.pid, new Confirmed(NextendoFriends.REMOVE, x.pid, null)), again);
            else onConfirm(a, provider, body, NextendoText.blockTitle(n), OnlineText.blockText(n), OnlineText.BLOCK, true,
                    () -> provider.friendsAct(app, uid, NextendoFriends.BLOCK, x.pid, new Confirmed(NextendoFriends.BLOCK, x.pid, null)), again);
        }).setNegativeButton(OnlineText.CANCEL, null).create();
        show(d);
    }

    private static void addFriend(Activity a, OnlineProvider provider, LinearLayout body, String uid, Runnable again) {
        Context app = a.getApplicationContext();
        EditText f = new EditText(a);
        f.setSingleLine(true);
        f.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_CAP_CHARACTERS | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        f.setImeOptions(EditorInfo.IME_ACTION_DONE);
        f.setHint(OnlineText.FRIEND_CODE_HINT);
        f.setContentDescription(OnlineText.FRIEND_CODE);
        LinearLayout box = new LinearLayout(a);
        box.setOrientation(LinearLayout.VERTICAL);
        box.addView(f);
        PUi.add(box, PUi.small(a, OnlineText.friendCodeLine(provider.hostLabel(a))), 8);
        AlertDialog d = PUi.sheet(a, OnlineText.ADD_FRIEND, box).setPositiveButton(OnlineText.CONTINUE, null).setNegativeButton(OnlineText.CANCEL, null).create();
        d.setOnShowListener(x -> d.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(Feel.button(v -> {
            String code = friendCode(f.getText().toString());
            if (code == null) { Feel.refused(a); Toasts.makeText(a, OnlineText.CODE_FORM, Toast.LENGTH_LONG).show(); return; }
            d.dismiss();
            onConfirm(a, provider, body, NextendoText.sendTitle(code), null, OnlineText.SEND_REQUEST, false, NextendoText.TROUBLE_REQUEST,
                    () -> provider.friendsSend(app, uid, code, new Confirmed(NextendoFriends.SEND, 0, code)), again);
        })));
        f.setOnEditorActionListener((v, action, e) -> {
            boolean enter = e != null && e.getKeyCode() == android.view.KeyEvent.KEYCODE_ENTER && e.getAction() == android.view.KeyEvent.ACTION_DOWN;
            if (action != EditorInfo.IME_ACTION_DONE && !enter) return false;
            android.widget.Button b = d.getButton(AlertDialog.BUTTON_POSITIVE);
            if (b != null) b.performClick();
            return true;
        });
        show(d);
    }

    static String friendCode(String typed) {
        String s = typed == null ? "" : typed.replaceAll("[\\s-]", "").toUpperCase(Locale.ROOT);
        if (!s.matches("[A-Z]{2}[0-9]{12}")) return null;
        return s.substring(0, 2) + "-" + s.substring(2, 6) + "-" + s.substring(6, 10) + "-" + s.substring(10);
    }

    private static void onConfirm(Activity a, OnlineProvider provider, LinearLayout body, String title, String text, String yes, boolean danger, Supplier<NextendoAccount.Answer> op, Runnable again) {
        onConfirm(a, provider, body, title, text, yes, danger, NextendoText.TROUBLE_CHANGE, op, again);
    }

    private static void onConfirm(Activity a, OnlineProvider provider, LinearLayout body, String title, String text, String yes, boolean danger, int kind, Supplier<NextendoAccount.Answer> op, Runnable again) {
        Runnable go = () -> {
            keepFocus(body);
            ring(a, body);
            change(a, provider, kind, op, ok -> again.run());
        };
        if (danger) { PUi.confirmDanger(a, title, text == null ? "" : text, yes, go); return; }
        AlertDialog.Builder b = new Sheet(a).setTitle(title);
        if (text != null) b.setMessage(text);
        AlertDialog d = b.setPositiveButton(yes, Feel.confirm((x, w) -> go.run())).setNegativeButton(OnlineText.CANCEL, null).create();
        show(d);
    }

    static void change(Activity a, OnlineProvider provider, int kind, Supplier<NextendoAccount.Answer> op, Consumer<Boolean> done) {
        new Thread(() -> {
            NextendoAccount.Answer res;
            try { res = op.get(); }
            catch (RuntimeException e) { Log.w(TAG, "online change (" + provider.id() + "): " + e.getClass().getSimpleName()); res = BROKE; }
            NextendoAccount.Answer r = res;
            Log.i(TAG, "online change (" + provider.id() + "): " + r.outcome + " (HTTP " + r.code() + ")");
            a.runOnUiThread(() -> {
                if (a.isFinishing() || a.isDestroyed()) return;
                if (!r.ok()) Toasts.makeText(a, OnlineText.trouble(provider.displayName(), r.outcome.name(), r.code(), kind), Toast.LENGTH_LONG).show();
                done.accept(r.ok());
            });
        }, "pn-online-change").start();
    }

    private static int status(NextendoFriends.Person x) { return x.presence == null ? 0 : x.presence.status; }

    private static String line(NextendoFriends.Person x) {
        if (status(x) == 2) return NextendoText.playing(x.presence.game);
        return status(x) == 1 ? OnlineText.ONLINE_NOW : OnlineText.OFFLINE_NOW;
    }

    static LinearLayout row(Context c, NextendoFriends.Person x, String line) {
        LinearLayout r = PUi.row(c);
        r.setGravity(Gravity.CENTER_VERTICAL);
        r.setMinimumHeight(PUi.dp(c, 56));
        r.setPadding(PUi.dp(c, 12), PUi.dp(c, 6), PUi.dp(c, 12), PUi.dp(c, 6));
        String n = x.shown();
        TextView face = PUi.text(c, n.isEmpty() ? "?" : n.substring(0, n.offsetByCodePoints(0, 1)).toUpperCase(Locale.ROOT), 16, R.color.pn_text, 800);
        face.setGravity(Gravity.CENTER);
        GradientDrawable dot = new GradientDrawable();
        dot.setShape(GradientDrawable.OVAL);
        dot.setColor(PUi.col(c, R.color.pn_tint));
        face.setBackground(dot);
        face.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        r.addView(face, new LinearLayout.LayoutParams(PUi.dp(c, 38), PUi.dp(c, 38)));
        LinearLayout words = new LinearLayout(c);
        words.setOrientation(LinearLayout.VERTICAL);
        TextView name = PUi.text(c, n, 16, R.color.pn_text, 600);
        name.setSingleLine(true);
        name.setEllipsize(android.text.TextUtils.TruncateAt.END);
        if (x.favorite) {
            LinearLayout top = PUi.row(c);
            top.setGravity(Gravity.CENTER_VERTICAL);
            android.widget.ImageView star = new android.widget.ImageView(c);
            star.setImageDrawable(Icons.get(c, "star", Icons.Ink.NORMAL));
            star.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            LinearLayout.LayoutParams sl = new LinearLayout.LayoutParams(PUi.dp(c, 18), PUi.dp(c, 18));
            sl.rightMargin = PUi.dp(c, 6);
            top.addView(star, sl);
            top.addView(name, PUi.weight());
            words.addView(top);
        } else words.addView(name);
        if (line != null) {
            TextView l = PUi.small(c, line);
            l.setSingleLine(true);
            l.setEllipsize(android.text.TextUtils.TruncateAt.END);
            words.addView(l);
        }
        LinearLayout.LayoutParams wl = PUi.weight();
        wl.leftMargin = PUi.dp(c, 12);
        wl.rightMargin = PUi.dp(c, 8);
        r.addView(words, wl);
        String said = x.favorite ? n + ", " + OnlineText.FAVORITE : n;
        r.setContentDescription(line == null ? said : said + ". " + line);
        return r;
    }
}
