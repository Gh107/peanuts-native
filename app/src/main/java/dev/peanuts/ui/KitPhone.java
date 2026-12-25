package dev.peanuts.ui;

import android.content.Context;

import org.json.JSONException;
import org.json.JSONObject;

import dev.peanuts.app.GpuHere;
import dev.peanuts.build.KitRun;
import dev.peanuts.build.PnkNative;

/** This phone as the kits' test reports name it: its GPU and family, sorted by the same table the kits are (pnk-crates), and the driver a game starts with */
final class KitPhone {
    private KitPhone() {}

    /** Off the main thread the first time: it loads the library */
    static KitRun.Phone of(Context c, String titleId) {
        String name = GpuHere.name();
        if (name == null) return new KitRun.Phone(null, null, null);
        try {   // the phone's own driver that nobody has asked yet goes by the GPU's maker
            JSONObject o = new JSONObject(PnkNative.gpu(name, GpuHere.driverId(c, titleId), GpuHere.ownDriver(c, titleId) ? name : GpuHere.label(c, titleId)));
            if (o.optBoolean("ok", false)) return new KitRun.Phone(o.getString("gpu"), o.getString("group"), o.getString("driver"));
        } catch (JSONException e) { /* not known: the row says where the kit was tried */ }
        return new KitRun.Phone(name, null, null);
    }
}
