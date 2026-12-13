package dev.peanuts.local;

import android.content.Context;
import android.net.ConnectivityManager;
import android.net.LinkAddress;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.util.Log;

import java.io.IOException;
import java.net.Inet4Address;
import java.net.InetAddress;
import java.net.InterfaceAddress;
import java.net.NetworkInterface;
import java.util.Collections;

/** Peanuts Local: the LAN address others reach this device at, for the room code (CONTRACT C4); used by the Play together sheet and the Players tab */
public final class LanAddress {
    private LanAddress() {}

    private static final String TAG = "peanuts-local";   // LocalStart.TAG's, so the start's lines stay together in logcat

    /**
     * The device's LAN IPv4 others reach it at: the active Wi-Fi's (ConnectivityManager, LinkProperties), else the address of an interface of the device's own
     * hotspot (Android does not give the hotspot a Network; the interface list has it); only addresses in the module's LAN scope. null when there is none
     */
    public static RoomCode.Endpoint of(Context c) {
        ConnectivityManager cm = c.getSystemService(ConnectivityManager.class);
        Network n = cm == null ? null : cm.getActiveNetwork();
        NetworkCapabilities caps = n == null ? null : cm.getNetworkCapabilities(n);
        LinkProperties lp = n == null ? null : cm.getLinkProperties(n);
        if (caps != null && lp != null && (caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) || caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET))) {
            for (LinkAddress la : lp.getLinkAddresses()) {
                int ip = lanIp(la.getAddress());
                if (ip != 0) return new RoomCode.Endpoint(ip, RoomCode.PORT);
            }
        }
        try {   // the hotspot (or a Wi-Fi Android does not use as its default network): an interface that is up with a private address, Wi-Fi's names first;
                // never the mobile data's (carriers hand out 10.x addresses too). Android 11+ picks the hotspot's subnet at random, always RFC 1918
            RoomCode.Endpoint other = null;
            for (NetworkInterface ni : Collections.list(NetworkInterface.getNetworkInterfaces())) {
                String name = ni.getName();
                if (!ni.isUp() || ni.isLoopback() || name.matches("(rmnet|ccmni|clat|v4-|tun|dummy|ifb|ip6tnl|sit).*")) continue;
                for (InterfaceAddress ia : ni.getInterfaceAddresses()) {
                    int ip = lanIp(ia.getAddress());
                    if (ip == 0 || ip >>> 16 == 0xA9FE) continue;
                    if (name.matches("(wlan|swlan|ap|softap|wifi|eth).*")) return new RoomCode.Endpoint(ip, RoomCode.PORT);
                    if (other == null) other = new RoomCode.Endpoint(ip, RoomCode.PORT);
                }
            }
            return other;
        } catch (IOException | RuntimeException e) { Log.w(TAG, "interfaces: " + e); }
        return null;
    }

    /** a's IPv4 as an int when it is a LAN address others can reach (not loopback), else 0 */
    private static int lanIp(InetAddress a) {
        if (!(a instanceof Inet4Address)) return 0;
        byte[] b = a.getAddress();
        int ip = (b[0] & 0xff) << 24 | (b[1] & 0xff) << 16 | (b[2] & 0xff) << 8 | (b[3] & 0xff);
        return RoomCode.lan(ip) && ip >>> 24 != 127 ? ip : 0;
    }
}
