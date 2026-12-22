package dev.peanuts.app;

import android.app.Activity;
import android.os.Bundle;

/**
 * The USB controllers' entry in the manifest (res/xml/usb_pads.xml): with it, Android's question whether Peanuts may use such a controller (UsbPad) offers to keep the
 * answer for the device, and once kept the controller is Peanuts' at every plug-in with no question. Android opens this at a plug-in then: it shows nothing and ends,
 * the game's UsbPad takes the controller from the attach broadcast
 */
public final class UsbAttach extends Activity {
    @Override protected void onCreate(Bundle b) {
        super.onCreate(b);
        finish();
    }
}
