package dev.peanuts.online;

import java.util.List;

/**
 * Provider-neutral player-facing copy for Peanuts Online. Follows {@code UI-RULES.md}: no separator glyphs,
 * no em or en dashes, no exclamation marks, no emoji, and player words only (enforced by {@code OnlineTextJvmTest}).
 * Plain Java.
 */
public final class OnlineText {
    private OnlineText() {}

    // ---- Users screen row ----
    public static final String ROW = "Online";
    public static final String PEANUTS_ONLINE = "Peanuts Online";
    public static final String ONLINE_SERVICE = "Online service";
    public static final String ONLINE_SERVICES = "Online services";
    public static final String ONLINE_SERVICES_INTRO = "Connect an account to play supported games online.";
    public static final String OPEN_SERVICES = "Open online services";
    public static final String NOT_CONNECTED_ANY = "Not connected";
    public static final String STATUS_CONNECTED = "Connected";
    public static final String STATUS_NOT_CONNECTED = "Not connected";
    public static final String STATUS_EXPIRED = "Sign in again";
    public static final String STATUS_SIGNING_IN = "Signing in";
    public static final String CLOUD_SAVES_BADGE = "Cloud saves";
    public static final String LOBBY_YOUR = "In your lobby";
    public static final String LOBBY_THIS = "In this lobby";
    public static final String LOBBY_CODE_HINT = "Share with friends to join";
    public static final String SIGNING_IN = "Signing in";
    public static final String SIGN_IN = "Sign in", VERIFY = "Verify";
    public static final String EMAIL_OR_HANDLE = "Email or handle", PASSWORD = "Password";
    public static final String SHOW_PASSWORD = "Show password", HIDE_PASSWORD = "Hide password";
    public static final String PASSWORD_NOTE = "Your password is sent once over HTTPS and is never saved on this device.";
    public static final String SIGN_IN_NETWORK = "Could not reach the server. Check the internet connection and try again.";
    public static final String SIGN_IN_FAILED = "Sign-in did not finish. Try again.";
    public static final String TWO_FACTOR_TITLE = "Two-step code";
    public static final String TWO_FACTOR_HINT = "6-digit code or recovery code";
    public static final String CREDENTIALS_WRONG = "Wrong email or password.";
    public static final String TWO_FACTOR_WRONG = "Wrong two-step code.";
    public static final String TWO_FACTOR_LOCKED = "Too many wrong codes. Try again in 15 minutes.";
    public static final String DELETION_PENDING = "This account is scheduled for deletion. Restore it on the provider website first.";
    public static final String CONNECT = "Connect", DISCONNECT = "Disconnect", SIGN_IN_AGAIN = "Sign in again";
    public static final String CANCEL = "Cancel", CANCEL_SPOKEN = "Cancel the sign-in";
    public static final String LATER = "Later", NOT_NOW = "Not now", CONTINUE = "Continue", SAVE = "Save";
    public static final String TRY_AGAIN = "Try again", BACK = "Back", CHANGE = "Change";
    public static final String TESTED = "Tested", PARTLY_TESTED = "Partly tested", NOT_TESTED = "Not tested yet";
    public static final String REPORT_ONLINE = "Report online test";
    public static final String REPORT_ASK = "How did online play go?";
    public static final String REPORT_TITLE = "Your online test report";
    public static final String REPORT_OPEN = "Open the form", REPORT_COPY = "Copy", REPORT_COPIED = "Copied", REPORT_CLOSE = "Close";
    public static final String REPORT_NO_BROWSER = "No browser here. The report is copied.";
    public static final String READY_STATE = "Ready for online play", FLAG_NONE_SHORT = "None yet";
    public static final String ACCOUNT = "Account", USERNAME = "Username", FRIEND_CODE = "Friend code";
    public static final String SERVER = "Server", DEFAULT_SERVER = "Default server";
    public static final String CUSTOM_SERVER = "Custom server", USE_CUSTOM_SERVER = "Use a custom server";
    public static final String CUSTOM_SERVER_TITLE = "Custom server";
    public static final String CUSTOM_SERVER_HELP = "Enter an HTTPS server address and, if the server requires one, its client ID. Leave empty to use the default server.";
    public static final String CUSTOM_SERVER_HINT = "https://example.org";
    public static final String CUSTOM_SERVER_BAD = "Enter a valid HTTPS server address, or http://127.0.0.1 with a port for local testing.";
    public static final String CUSTOM_CLIENT_HINT = "Client ID (optional)";
    public static final String RESET_SERVER = "Use default server";
    public static final String ONLINE_PLAY = "Online play", GAMES = "Games that play online", GAMES_NONE = "None in the library";
    public static final String FRIENDS_AND_ACTIVITY = "Friends and activity", FRIENDS = "Friends", SHOW_PLAYING = "Show friends what I play", PLAY_HISTORY = "Play history";
    public static final String REFRESH = "Refresh", PENDING = "Pending", YOUR_FRIEND_CODE = "Your friend code";
    public static final String CHANGE_FLAG = "Change flag", PHONE_OWN = "Use the phone's own", FLAG_PICK = "Your flag in games";
    public static final String FLAG_NONE = "Your flag in games: none yet";
    public static final String OPEN_ACCOUNT = "Opens the account's page";
    public static final String ON = "On", OFF = "Off";
    public static final String ASK_SMALL = "Local play with friends needs no account. You can connect later under Users.";
    public static final String NOTICE_SUBTITLE = "Shown once on this device";
    public static final String READING_VERSION = "Checking the game's version";
    public static final String VERSION = "Game version";
    public static final String SWITCH = "Online play";
    public static final String CARD_OFF = "Online play is off for this start";
    public static final String RESTART = "Restart online";
    public static final String RESTART_LINE = "Online works now. Restart the game to go online: progress since the last save is lost.";
    public static final String SIGN_IN_FIRST = "Sign in under Settings, Users, then come back and restart the game.";
    public static final String SERVICE_RUSTENDO = "Service provided by Rustendo";
    public static final String SERVICE_OPENPAK = "Service provided by OpenPak";

    // ---- Friends & activity ----
    public static final String FRIENDS_REQUESTS = "Friend requests", FRIENDS_SENT = "Waiting for an answer", FRIENDS_BLOCKED = "Blocked";
    public static final String ADD_FRIEND = "Add a friend", SEND_REQUEST = "Send request", ACCEPT = "Accept", DECLINE = "Decline", UNBLOCK = "Unblock";
    public static final String FAVORITE = "Favorite", MAKE_FAVORITE = "Make a favorite", NOT_FAVORITE = "No longer a favorite", REMOVE_FRIEND = "Remove friend", BLOCK = "Block";
    public static final String WANTS_TO_BE_FRIENDS = "Wants to be friends", WAITING_FOR_ANSWER = "Hasn't answered yet", ONLINE_NOW = "Online", OFFLINE_NOW = "Offline";
    public static final String FRIEND_CODE_HINT = "SW-1234-5678-9012";
    public static final String CODE_FORM = "A friend code has two letters and twelve digits, like SW-1234-5678-9012.";
    public static final String FRIENDS_PLAYING = "Friends playing now", PLAYING_NOW = "Playing now";
    public static final String NO_FRIENDS_PLAYING = "None of your friends plays this game right now.";
    public static final String NEEDS_SIGN_IN = "This needs one more sign-in";
    public static final String NOT_KEPT = "Peanuts couldn't keep that. Try again.";
    public static final String UPDATE_PERMISSIONS = "Update permissions";
    public static final String REVIEW = "Review";
    public static final String PERMISSIONS_AVAILABLE = "New permissions available";
    public static final String PERMISSIONS_AVAILABLE_LINE = "Some optional features need your approval before they can run.";
    public static final String PERMISSIONS_SHEET_TITLE = "Update permissions";
    public static final String PERMISSIONS_SHEET_KEEP = "Existing features keep working if you skip this.";
    public static final String PERMISSIONS_UPDATED = "Permissions updated.";
    public static final String PERMISSIONS_KEPT = "Kept your current permissions.";
    public static final String PERMISSIONS_FAILED = "Could not update permissions. Your existing access did not change. Check the internet connection and try again.";
    public static final String CLOUD_SAVES_NEEDS_PERMISSION = "Needs cloud saves permission";

    // ---- Parameterized provider copy ----
    public static String connectedSummary(List<String> names) {
        return names == null || names.isEmpty() ? NOT_CONNECTED_ANY : "Connected to " + String.join(", ", names);
    }
    public static String notConnected(String provider) { return provider + ", not connected. For games' own online modes."; }
    public static String notConnectedShort(String provider) { return provider + ", not connected"; }
    public static String noApplication(String provider) { return "This version of Peanuts can't sign in to " + provider + "."; }
    public static String noApplicationCustom(String provider) { return "Add a client ID or choose a custom server to sign in to " + provider + "."; }
    public static String signInWith(String provider) { return "Sign in with " + provider; }
    public static String connected(String provider, String username) {
        return username == null || username.isEmpty() ? provider + ", connected" : provider + ", " + username;
    }
    public static String expired(String provider, String username) { return connected(provider, username) + ". The sign-in ran out."; }
    public static String stateHeld(String provider) { return "Held back by " + provider; }
    public static String accountOf(String provider, String user) { return provider + " account of " + user; }
    public static String onProviderLine(String provider, String account) {
        return (account == null || account.isEmpty() ? "Connected" : account) + " on " + provider;
    }
    public static String providerNameLabel(String provider) { return provider + " name"; }
    public static String openSite(String host) { return "Open " + host; }
    public static String section(String provider) { return "Online play with " + provider; }
    public static String cardOn(String provider) { return "Online with " + provider; }
    public static String switchLine(String provider) { return "The game's own online menu plays on " + provider + ", with players worldwide. Off: this game stays offline."; }
    public static String intro(String game, String provider) { return game + "'s online mode plays on " + provider + ", with players worldwide."; }
    public static String playingAs(String user) { return "Playing as " + user; }
    public static String playingLine(String provider, String account) { return provider + " account " + account + ". Who plays is chosen on Home."; }
    public static String noAccount(String user) { return user + " has no online account."; }
    public static String version(String provider, String required, String installed) {
        if (installed == null) return provider + " plays version " + required + ".";
        return provider + " plays version " + required + ". " + (required.equals(installed) ? "Yours is the same." : "Yours is " + installed + ".");
    }
    public static String cardAccount(String provider, String account) {
        return account == null || account.isEmpty() ? "Playing with your " + provider + " account" : "Playing as " + account;
    }
    public static String cardFlag(String country) { return country == null ? "No flag beside your name" : country + "'s flag beside your name"; }
    public static String flagHelp(String user) { return "Shown next to " + user + "'s name in online matches. Pick any country, or keep the phone's own."; }
    public static String flagTitle(String country) { return "Your flag in games: " + country; }
    public static String phoneFlag(String country) { return country == null ? "The phone's own" : "The phone's own (" + country + ")"; }
    public static String rowSpoken(String line, String action) { return ROW + ". " + line + (action == null ? "" : ". " + action); }
    public static String askTitle(String user) { return "Play online as " + user + "?"; }
    public static String askText(String provider, String user) {
        return "Connect " + user + "'s " + provider + " account to play games' own online modes, like worldwide races. The sign-in opens in the browser.";
    }
    public static String disconnectTitle(String provider, String account, String user) {
        return "Disconnect " + (account == null || account.isEmpty() ? provider : account) + " from " + user + "?";
    }
    public static String disconnectText(String provider, String user, boolean shared) {
        return shared
                ? "The sign-in is removed from this device. Another user here plays with the same " + provider + " account, so it stays signed in there. " + user + " plays offline until you connect again."
                : "The sign-in is removed from this device and ended at " + provider + ". " + user + " plays offline until you connect again. The " + provider + " account itself stays as it is.";
    }
    public static String noticeTitle(String provider) { return "Online play with " + provider; }
    public static String[] notice(String provider, String host) {
        return notice(provider, host, true, true);
    }
    public static String[] notice(String provider, String host, boolean oauthSignIn, boolean hasPresence) {
        java.util.List<String> lines = new java.util.ArrayList<>();
        lines.add("Online play connects a game to " + provider + " (" + host + "), an independent community service. It is not part of Peanuts Native or Nintendo.");
        lines.add(provider + " gets your " + provider + " account, the game and its version, and your internet address.");
        lines.add("In a match, the other players' consoles and phones connect to yours directly and see your name and internet address.");
        if (hasPresence) {
            lines.add("Your friends on " + provider + " see which game you play only after you turn on Show friends what I play, on your Online account in Settings › Users.");
        }
        lines.add(provider + "'s own rules and privacy policy apply there. Only games tested for online play go online, and only without mods and cheats.");
        lines.add(oauthSignIn
                ? "You sign in on " + host + ". Peanuts never asks for your password."
                : "You sign in with your " + provider + " account in Peanuts. Your password is sent once over HTTPS to " + host + " and is never saved.");
        return lines.toArray(new String[0]);
    }
    public static String connectedNote(String provider, String user, String username) {
        return user + " is connected to " + provider + (username == null || username.isEmpty() ? "." : " as " + username + ".");
    }
    public static String failTitle(String user) { return user + " isn't connected yet"; }
    public static String failLine(String provider, String host, String why) {
        String w = why == null ? "" : why;
        if (w.equals("timeout")) return "The browser didn't answer within 5 minutes. Nothing changed.";
        if (w.startsWith("no_game_token")) {
            String line = null;
            try { line = refused(provider, host, OnlineStatus.Reason.valueOf(w.substring(w.indexOf(':') + 1))); }
            catch (IllegalArgumentException e) { /* no specific reason */ }
            return line != null ? line : "Signed in, but " + provider + " gave no online pass yet. Try again in a moment.";
        }
        if (w.equals("wait")) return provider + " asked Peanuts to wait a moment. Try again in a minute. Nothing changed.";
        if (w.equals("busy")) return "Another sign-in is still open. Finish it in the browser first.";
        if (w.equals("denied") || w.equals("mismatch") || w.equals("no_tokens")) return "The sign-in didn't finish in the browser. Nothing changed.";
        if (w.equals("no_application")) return noApplication(provider);
        return "The sign-in didn't finish. Nothing changed. Check the internet connection and try again.";
    }
    public static String noFriends(String provider) { return "No friends on " + provider + " yet. Add one with their friend code."; }
    public static String listCut(String provider) { return provider + " sent more than 300. These are the first 300."; }
    public static String friendCodeLine(String host) { return "Your friend's code is on their account page in Peanuts, or on " + host + "."; }
    public static String removeText(String provider, String name) { return name + " is no longer your friend on " + provider + ", in every game. Either of you can send a new request later."; }
    public static String blockText(String name) { return "Blocking ends your friendship with " + name + " and moves them to Blocked. You can unblock them there."; }
    public static String signInRanOut(String provider) { return "The sign-in to " + provider + " ran out. Sign in again to see this."; }
    public static String needsSignInText(String provider) { return "This sign-in is from before Peanuts showed friends and play history. Sign in once more and allow them on " + provider + "'s page."; }
    public static String noHistory(String provider) { return provider + " has no games in this account's play history yet."; }
    public static String profileFlagTitle(String provider, String country) { return "Show " + country + " on your " + provider + " profile too?"; }
    public static String profileFlagLine(String host) { return "Other players see your profile's flag on " + host + ". Not now keeps the one it shows."; }
    public static String showOnProvider(String provider) { return "Show on " + provider; }
    public static String profileFlagDone(String provider, String country) { return "Your " + provider + " profile shows " + country + " now."; }
    public static String chooseService(String game) { return "Choose the online service for " + game + "."; }

    public static String refused(String provider, String host, OnlineStatus.Reason r) {
        if (r == null) return null;
        switch (r) {
            case APP_SUSPENDED: return provider + " turned this version of Peanuts away for now.";
            case APP_BLOCKED: return "This " + provider + " account blocked Peanuts. Allow it again under the account's apps on " + host + ".";
            case EMAIL_NOT_VERIFIED: return provider + " needs a confirmed e-mail address. Confirm it on " + host + ".";
            case DISCORD_NOT_LINKED: return provider + " needs a linked Discord account. Link it on " + host + ".";
            case ACCOUNT_SUSPENDED: return provider + " suspended this account. " + host + " says more.";
            case ACCOUNT_CLOSED: return "This " + provider + " account is closed. Connect another one.";
            case ACCOUNT_UNKNOWN: return provider + " doesn't know this account anymore. Sign in again.";
            case ONLINE_ELSEWHERE: return "This " + provider + " account plays online on another device right now. Here it works a few minutes after that game ends.";
            case ACCOUNT_REFUSED: return provider + " holds this account back from online play right now. " + host + " says why.";
            default: return null;
        }
    }

    public static boolean fixedOnProviderSite(OnlineStatus.Reason r) {
        return NextendoText.fixedOnNextendo(r);
    }

    public static String trouble(String provider, String outcome, int code, int kind) {
        switch (outcome) {
            case "NETWORK": case "UNAVAILABLE": return provider + " didn't answer. Check the connection and try again.";
            case "WAITING": return provider + " asked Peanuts to wait a moment. Try again shortly.";
            case "NOT_GRANTED": case "MISSING_PERMISSION": return NEEDS_SIGN_IN + ".";
            case "SIGNED_OUT": case "SIGN_IN_AGAIN": return "The sign-in to " + provider + " ran out. Sign in again under Users.";
            case "APP_SUSPENDED": return provider + " turned this version of Peanuts away for now.";
            default:
                if (kind == NextendoText.TROUBLE_REQUEST && code == 404) return provider + " knows no player with this friend code.";
                if (kind == NextendoText.TROUBLE_REQUEST && code == 400) return "That's your own friend code.";
                if (kind == NextendoText.TROUBLE_REQUEST && code == 409) return "A friend list is full at 300 friends.";
                return kind == NextendoText.TROUBLE_LIST ? provider + " didn't send the list." : provider + " didn't take that change.";
        }
    }

    public static String reachPill(String provider, NextendoText.Reach r) {
        return r == NextendoText.Reach.NO_ANSWER ? provider + " isn't reachable" : r.pill;
    }

    public static String reachLine(String provider, NextendoText.Reach r) {
        return r == NextendoText.Reach.NO_ANSWER ? provider + " isn't reachable right now. Playing offline works." : r.line;
    }

    public static String connectionLine(String provider, NextendoText.Connection conn) {
        switch (conn) {
            case CONNECTED: return "Connected to " + provider + ".";
            case PLAYING: return "Playing online on " + provider + ".";
            case NO_ANSWER: return provider + " didn't answer. Check the internet connection, then try again in the game.";
            default: return conn.line;
        }
    }

    public static NextendoText.Say say(String provider, String host, NextendoText.Reach reach, boolean turnedOff, OnlineStatus.Reason reason, int mods,
            boolean expired, String user, String account, String required, String installed) {
        if (turnedOff) return new NextendoText.Say("Off for this game", "Online play is off for this game.", NextendoText.Way.TURN_ON, "Turn on");
        if (reason != null && reason != OnlineStatus.Reason.AVAILABLE) switch (reason) {
            case NO_APPLICATION: return new NextendoText.Say("Not in this version of Peanuts", noApplication(provider), NextendoText.Way.NONE, null);
            case SIGNED_OUT:
                return expired
                        ? new NextendoText.Say("Sign in again", user + "'s sign-in to " + provider + " ran out.", NextendoText.Way.SIGN_IN_AGAIN, SIGN_IN_AGAIN)
                        : new NextendoText.Say("Connect an online account", noAccount(user), NextendoText.Way.CONNECT, CONNECT);
            case NOT_VERIFIED: return new NextendoText.Say("Not on " + provider + " right now", provider + " doesn't offer online play for this game right now.", NextendoText.Way.NONE, null);
            case CATALOG_UNKNOWN: return new NextendoText.Say("Checking " + provider + "'s game list", "Peanuts hasn't read " + provider + "'s list of games and versions yet. It does with an internet connection.", NextendoText.Way.NONE, null);
            case NEEDS_UPDATE:
                return new NextendoText.Say(required == null ? "Needs another version" : "Needs version " + required,
                        (required == null ? provider + " plays another version of this game." : version(provider, required, installed)) + " Import the update, then build the game again.",
                        NextendoText.Way.BUILD, "Build");
            case BUILD_UNKNOWN: return new NextendoText.Say("Build the game first", "Peanuts doesn't know this game's build yet. Build it once, then it can go online.", NextendoText.Way.BUILD, "Build");
            case APP_SUSPENDED: return new NextendoText.Say("Turned away by " + provider, refused(provider, host, reason), NextendoText.Way.NONE, null);
            case APP_BLOCKED: return new NextendoText.Say("Peanuts is blocked on " + provider, user + "'s " + provider + " account blocked Peanuts. Allow it again under the account's apps.", NextendoText.Way.NEXTENDO, openSite(host));
            case EMAIL_NOT_VERIFIED: return new NextendoText.Say("Confirm your e-mail on " + provider, provider + " needs a confirmed e-mail address before online play.", NextendoText.Way.NEXTENDO, openSite(host));
            case DISCORD_NOT_LINKED: return new NextendoText.Say(provider + " needs your Discord linked", provider + " needs a linked Discord account before online play.", NextendoText.Way.NEXTENDO, openSite(host));
            case ACCOUNT_SUSPENDED: return new NextendoText.Say("Account suspended on " + provider, provider + " suspended " + user + "'s account. " + host + " says more.", NextendoText.Way.NEXTENDO, openSite(host));
            case ACCOUNT_CLOSED: return new NextendoText.Say("Account closed on " + provider, user + "'s " + provider + " account is closed. Connect another one under Settings, Users.", NextendoText.Way.NONE, null);
            case ACCOUNT_UNKNOWN: return new NextendoText.Say("Sign in again", provider + " doesn't know " + user + "'s account anymore.", NextendoText.Way.SIGN_IN_AGAIN, SIGN_IN_AGAIN);
            case ONLINE_ELSEWHERE: return new NextendoText.Say("Online on another device", user + "'s " + provider + " account plays online somewhere else right now. Here it works a few minutes after that game ends.", NextendoText.Way.NONE, null);
            case ACCOUNT_REFUSED: return new NextendoText.Say("Held back by " + provider, provider + " holds " + user + "'s account back from online play right now. " + host + " says why.", NextendoText.Way.NEXTENDO, openSite(host));
            case NO_GAME_TOKEN: return new NextendoText.Say("Renewing the online pass", user + "'s online pass ran out. Peanuts renews it when it has internet, then the game can go online. If this stays, check on " + provider + " that the account's e-mail is confirmed, or sign in again under Settings, Users.", NextendoText.Way.NONE, null);
            default: break;
        }
        if (mods > 0) return new NextendoText.Say("Off while mods or cheats are on",
                "Online play needs the game without mods and cheats." + (mods == NextendoText.SOME ? "" : mods == 1 ? " 1 is on." : " " + mods + " are on."), NextendoText.Way.MODS, "Mods & Cheats");
        if (reach != NextendoText.Reach.OK) return new NextendoText.Say(reachPill(provider, reach), reachLine(provider, reach), NextendoText.Way.NONE, null);
        boolean named = account != null && !account.isEmpty();
        return new NextendoText.Say(named ? "Plays online as " + account : "Plays online", "Ready to play online" + (named ? " as " + account : "") + ".", NextendoText.Way.NONE, null);
    }

    public static String testedChip(int testedCount, int totalCount) {
        if (totalCount > 0 && testedCount >= totalCount) return TESTED;
        return testedCount > 0 ? PARTLY_TESTED : NOT_TESTED;
    }
    public static String reportOnlineLine(String provider) { return "Tell us if online play worked on " + provider + "."; }
    public static String reportHint(String provider) { return "Attach your newest game run log on GitHub so online play can be marked tested for " + provider + "."; }
    public static String supportedGames(int count) {
        if (count <= 0) return null;
        return count == 1 ? "1 supported game" : count + " supported games";
    }
    public static String onlinePlayers(int players, int lobbies) {
        if (players <= 0) return null;
        String who = players == 1 ? "1 player online" : players + " players online";
        if (lobbies <= 0) return who;
        return players + " online, " + (lobbies == 1 ? "1 lobby" : lobbies + " lobbies");
    }
    public static String liveNow(int players) {
        if (players <= 0) return null;
        return players + " online";
    }
    public static String playedSessionsLine(long sessions, String when) {
        String count = sessions == 1 ? "1 session" : sessions + " sessions";
        return when == null || when.isEmpty() ? count : count + ", " + when;
    }

    public static String scopeTitle(String scope) {
        if (scope == null) return "Account access";
        switch (scope) {
            case "activity": return "Play history";
            case "saves": return "Cloud saves";
            case "presence": return "Online presence";
            case "friends": return "Friends";
            case "game": return "Online play";
            case "game_details": return "Game profiles";
            default: return "Account access";
        }
    }

    public static String scopeSummary(String scope) {
        if (scope == null) return "Use additional account features.";
        switch (scope) {
            case "activity": return "See what you and your friends played.";
            case "saves": return "Back up and restore your save files.";
            case "presence": return "Show friends what you are playing.";
            case "friends": return "View and manage your friend list.";
            case "game": return "Connect supported games online.";
            case "game_details": return "View saved game details on your account.";
            default: return "Use additional account features.";
        }
    }

    public static String continueOn(String provider) { return "Continue on " + provider; }

    public static String featureNeedsPermission(String scope, String provider) {
        String verb = "saves".equals(scope) || "friends".equals(scope) || "game_details".equals(scope) ? " need " : " needs ";
        return scopeTitle(scope) + verb + "one more permission on " + provider + ".";
    }

    public static String presencePermissionBody(String provider) {
        return "Showing friends what you are playing needs one more permission on " + provider + ". Your existing access stays as it is if you skip this.";
    }

    public static String upgradeFailLine(String provider, String why) {
        String w = why == null ? "" : why;
        if (w.equals("wait")) return provider + " asked Peanuts to wait a moment. Your existing access did not change. Try again in a minute.";
        if (w.equals("busy")) return "Another sign-in is still open. Finish it in the browser first.";
        if (w.equals("timeout")) return "The browser did not answer within 5 minutes. Your existing access did not change.";
        return PERMISSIONS_FAILED;
    }

    public static List<String> samplePlayers(String lines) { return NextendoText.players(lines); }
}
