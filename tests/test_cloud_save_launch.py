"""Run the production auto-sync against a fake activity boundary and a stalled save."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

JAVA = Path(__file__).resolve().parents[1] / "app/src/main/java/dev/peanuts"
CLOUD = JAVA / "cloud"


class CloudLaunch(unittest.TestCase):
    def test_cancelled_or_failed_start_has_no_acknowledgement(self):
        main = (JAVA / "app/MainActivity.java").read_text(encoding="utf-8")
        self.assertNotIn("CloudSaveAutoSync.noteLaunched", main)
        self.assertEqual(main.count("CloudSaveAutoSync.watchStart"), 1)  # program switch
        screens = (JAVA / "screens/Screens.java").read_text(encoding="utf-8")
        self.assertLess(screens.index("WhoPlaysActivity.ask("), screens.index("CloudSaveAutoSync.watchStart"))
        game = (JAVA / "app/GameActivity.java").read_text(encoding="utf-8")
        self.assertLess(game.index("GameLaunchPolicy.startHost("), game.index("CloudSaveAutoSync.started("))
        self.assertIn("getIntent(), startUser(), savePlayed", game)
        self.assertIn("savePlayed != null && testSave == null && !dev.peanuts.build.ShaderCapture.active", game)
        bridge = (JAVA / "app/SaveCloudBridge.java").read_text(encoding="utf-8")
        self.assertIn("SaveStore.inUse(base)", bridge)
        self.assertIn("UserSaves.locked(base, save", bridge)

    @unittest.skipUnless(shutil.which("javac") and shutil.which("java"), "requires JDK")
    def test_cross_process_handoff_and_busy_resume(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            for name, text in STUBS.items():
                (d / (name.rsplit(".", 1)[1] + ".java")).write_text(
                    "package " + name.rsplit(".", 1)[0] + ";\n" + text, encoding="utf-8")
            sources = ["CloudSaveAutoSync", "CloudUpload", "CloudSaveText", "CloudSaveEntry", "CloudSaveState", "CloudSaveCapability", "CloudJson"]
            subprocess.run(["javac", "-encoding", "UTF-8", "-d", tmp, *map(str, d.glob("*.java")),
                            *(str(CLOUD / (s + ".java")) for s in sources)], check=True)
            subprocess.run(["java", "-cp", tmp, "dev.peanuts.cloud.Probe"], check=True, timeout=20)


STUBS = {
    "android.content.Context": """public class Context {
        public java.io.File getCacheDir(){throw new AssertionError("no previous save");}
        public Context getApplicationContext() { return this; }
        public java.util.concurrent.Executor getMainExecutor(){return Runnable::run;}
        public <T> T getSystemService(Class<T> type) { return null; }
    }""",
    "android.content.Intent": """public class Intent {
        java.util.Map<String,Object> extras = new java.util.HashMap<>();
        public Intent putExtra(String k, Object v) { extras.put(k,v); return this; }
        public String getStringExtra(String k) { return (String)extras.get(k); }
        @SuppressWarnings("unchecked") public <T> T getParcelableExtra(String k) { return (T)extras.get(k); }
    }""",
    "android.net.ConnectivityManager": """public class ConnectivityManager {
        public Network getActiveNetwork(){return null;}
        public NetworkCapabilities getNetworkCapabilities(Network n){return null;}
    }""",
    "android.net.Network": "public class Network {}",
    "android.net.NetworkCapabilities": """public class NetworkCapabilities {
        public static int TRANSPORT_WIFI; public boolean hasTransport(int v){return false;}
    }""",
    "android.os.Build": 'public class Build { public static final String MODEL="test"; }',
    "android.os.Bundle": """public class Bundle {
        java.util.Map<String,String> values = new java.util.HashMap<>();
        IBinder binder;
        public void putString(String k,String v){values.put(k,v);}
        public String getString(String k){return values.get(k);}
        public void putBinder(String k,IBinder b){binder=b;}
        public IBinder getBinder(String k){return binder;}
    }""",
    "android.os.ResultReceiver": """public class ResultReceiver {
        public static boolean defer;
        public static Runnable delivery;
        public ResultReceiver(Object h){}
        protected void onReceiveResult(int code, Bundle b){}
        public void send(int code, Bundle b){
            if(defer) delivery=()->onReceiveResult(code,b);
            else onReceiveResult(code,b);
        }
    }""",
    "android.os.RemoteException": "public class RemoteException extends Exception {}",
    "android.os.IBinder": """public interface IBinder {
        interface DeathRecipient { void binderDied(); }
        void linkToDeath(DeathRecipient r,int flags) throws RemoteException;
    }""",
    "android.os.Binder": """public class Binder implements IBinder {
        public static Binder last;
        public Binder(){last=this;}
        DeathRecipient callback;
        boolean alive=true;
        public void linkToDeath(DeathRecipient r,int flags) throws RemoteException {
            if(!alive)throw new RemoteException();
            if(callback!=null)throw new AssertionError("duplicate registration");
            callback=r;
        }
        public void exit(){alive=false; if(callback!=null)callback.binderDied();}
    }""",
    "android.widget.Toast": """public class Toast {
        public static final int LENGTH_LONG=1;
        public static String shown;
        private final String text;
        public Toast(String text){this.text=text;}
        public void show(){shown=text;}
    }""",
    "dev.peanuts.ui.Toasts": """public class Toasts {
        public static android.widget.Toast makeText(android.content.Context c,String text,int duration){
            return new android.widget.Toast(text);
        }
    }""",
    "android.util.Log": """public class Log {
        public static void w(String k,String v){throw new AssertionError(v);}
        public static void i(String k,String v){}
    }""",
    "dev.peanuts.app.SaveCloudArchive": """public class SaveCloudArchive implements AutoCloseable {
        public static class UnreadableBackup extends java.io.IOException {}
        public java.io.File file=new java.io.File("archive");
        public void close(){}
    }""",
    "dev.peanuts.app.SaveCloudBridge": """import java.io.*;
    import java.util.concurrent.*;
    public class SaveCloudBridge {
        public static void keepPrevious(Object a,String uid,String title,String provider,File f,String hash){
            throw new AssertionError("no previous save");
        }
        public static volatile Thread worker;
        public static CountDownLatch allow=new CountDownLatch(1);
        public static CountDownLatch inspecting=new CountDownLatch(1);
        public static volatile boolean busy=true;
        public static volatile int count;
        public static File played=new File("save_user_B").getAbsoluteFile();
        public static class LocalInfo {
            public File saveDir=played;
            public boolean running=false, busy=SaveCloudBridge.busy, exists=true;
            public long sizeBytes=1, modifiedEpochSec=1;
            public int fileCount=1;
            public String sha256="a".repeat(64);
        }
        public static LocalInfo inspect(Object app,String uid,String title) {
            if (!uid.equals("B") || !title.equals("0100000000000000")) throw new AssertionError("wrong owner or edition");
            worker=Thread.currentThread();
            count++;
            inspecting.countDown();
            try { if (!allow.await(5,TimeUnit.SECONDS)) throw new AssertionError("blocked resume"); }
            catch (InterruptedException e){throw new AssertionError(e);}
            return new LocalInfo();
        }
        public static SaveCloudArchive exportZip(Object a,String uid,String title,long cap,LocalInfo local) throws IOException {
            if (!uid.equals("B") || !played.equals(local.saveDir)) throw new AssertionError("wrong save");
            return new SaveCloudArchive();
        }
    }""",
    "dev.peanuts.cloud.Probe": """import android.content.*;
    import android.os.Binder;
    import dev.peanuts.app.SaveCloudBridge;
    import java.io.File;
    import java.util.*;
    import java.util.concurrent.*;
    class CloudSaveStore {
        static boolean autoUpload(Context c){return true;}
        static boolean wifiOnly(Context c){return false;}
        static File ledgerFile(Context c,String b,String uid){return null;}
        static String note;
        static void lastAutoNote(Context c,String text){note=text;}
    }
    class CloudSaveLedger {
        static Map<String,CloudSaveState.LedgerEntry> load(File f){return new HashMap<>();}
        static int recorded;
        static void recordSync(File f,String id,CloudSaveState.LedgerEntry le){recorded++;}
    }
    class CloudSaveBackends {
        static CloudSaveBackend selected(Context c,String uid){
            if(!uid.equals("B"))throw new AssertionError("provider UID");
            return new CloudSaveBackend();
        }
    }
    class CloudDownload implements AutoCloseable {
        File file;
        CloudDownload(File directory){throw new AssertionError("no previous save");}
        public void close(){}
    }
    class CloudSaveBackend {
        enum Kind { FOLDER }
        static class Result<T> { boolean ok=true, unverifiedUpload; T value; String errorCode, message; }
        static boolean unverified;
        static int uploads;
        String id(){return "fake";}
        String displayName(){return id();}
        Kind kind(){return Kind.FOLDER;}
        boolean has(CloudSaveCapability cap){return true;}
        long maxSaveBytes(){return 64;}
        Result<List<CloudSaveEntry>> list(Context c,String uid){
            Result<List<CloudSaveEntry>> r=new Result<>(); r.value=Collections.emptyList(); return r;
        }
        Result<List<CloudSaveEntry>> listForTitle(Context c,String uid,String title){return list(c,uid);}
        Result<Void> download(Context c,String uid,String tid,File f){throw new AssertionError("no previous save");}
        Result<Void> upload(Context c,String uid,String tid,File f,CloudSaveEntry entry){
            if(!uid.equals("B") || !tid.equals("0100000000000000"))throw new AssertionError("wrong provider");
            uploads++;
            Result<Void> r=new Result<>();
            r.unverifiedUpload=unverified;
            if(unverified)r.message=CloudSaveText.WEBDAV_UPLOAD_UNVERIFIED;
            return r;
        }
    }
    public class Probe {
        static void check(boolean ok){if(!ok)throw new AssertionError();}
        static void finish() throws Exception {
            check(SaveCloudBridge.inspecting.await(5,TimeUnit.SECONDS));
            check(SaveCloudBridge.worker!=Thread.currentThread());
            SaveCloudBridge.allow.countDown();
            SaveCloudBridge.worker.join(5000);
            check(!SaveCloudBridge.worker.isAlive());
            SaveCloudBridge.inspecting=new CountDownLatch(1);
        }
        public static void main(String[] args) throws Exception {
            Context home=new Context();
            String card="0100000000000000";
            Intent cancelled=new Intent().putExtra("title_id",card);
            CloudSaveAutoSync.watchStart(home,cancelled);
            android.os.ResultReceiver receiver=cancelled.getParcelableExtra("dev.peanuts.cloud.started");
            receiver.send(0,null);
            CloudSaveAutoSync.onLauncherResumed(home);
            check(SaveCloudBridge.count==0);
            Intent game=new Intent().putExtra("title_id","0400000000000001").putExtra("peanuts_list_id",card);
            CloudSaveAutoSync.watchStart(home,game);
            CloudSaveAutoSync.started(game,"B",SaveCloudBridge.played);
            CloudSaveAutoSync.onLauncherResumed(home);
            CloudSaveAutoSync.onLauncherResumed(home);
            check(SaveCloudBridge.count==0);
            Binder.last.exit();
            finish();
            check(CloudSaveBackend.uploads==0);
            SaveCloudBridge.busy=false;
            CloudSaveAutoSync.onLauncherResumed(home);
            finish();
            check(CloudSaveBackend.uploads==1 && SaveCloudBridge.count==2);
            CloudSaveAutoSync.onLauncherResumed(home);
            check(SaveCloudBridge.count==2);
            CloudSaveAutoSync.started(game,"B",new File("old-save"));
            Binder.last.exit();
            CloudSaveAutoSync.onLauncherResumed(home);
            finish();
            check(CloudSaveBackend.uploads==1);

            // Home has already resumed when the start acknowledgement arrives.
            Intent late=new Intent().putExtra("title_id",card);
            CloudSaveAutoSync.watchStart(home,late);
            CloudSaveAutoSync.onLauncherResumed(home);
            CloudSaveAutoSync.started(late,"B",SaveCloudBridge.played);
            check(SaveCloudBridge.count==3);
            Binder.last.exit();
            finish();
            check(CloudSaveBackend.uploads==2 && SaveCloudBridge.count==4);

            // The process can also be gone by the time Binder delivers the acknowledgement.
            android.os.ResultReceiver.defer=true;
            Intent fast=new Intent().putExtra("title_id",card);
            CloudSaveAutoSync.watchStart(home,fast);
            CloudSaveAutoSync.started(fast,"B",SaveCloudBridge.played);
            Binder.last.exit();
            CloudSaveAutoSync.onLauncherResumed(home);
            android.os.ResultReceiver.delivery.run();
            finish();
            check(CloudSaveBackend.uploads==3 && SaveCloudBridge.count==5);
            check(CloudSaveLedger.recorded==3);

            // A successful PUT without a strong ETag warns the player and leaves the ledger alone.
            android.os.ResultReceiver.defer=false;
            CloudSaveBackend.unverified=true;
            Intent unverified=new Intent().putExtra("title_id",card);
            CloudSaveAutoSync.watchStart(home,unverified);
            CloudSaveAutoSync.started(unverified,"B",SaveCloudBridge.played);
            Binder.last.exit();
            finish();
            check(CloudSaveBackend.uploads==4 && CloudSaveLedger.recorded==3);
            check(CloudSaveText.WEBDAV_UPLOAD_UNVERIFIED.equals(CloudSaveStore.note));
            check(CloudSaveText.WEBDAV_UPLOAD_UNVERIFIED.equals(android.widget.Toast.shown));
        }
    }""",
}
