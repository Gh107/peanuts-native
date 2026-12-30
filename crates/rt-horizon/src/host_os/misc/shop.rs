// SPDX-License-Identifier: GPL-3.0-only
//! nn::ec: the shop, which this console does not have. The queue of purchased items is empty, every page closes at once and no request to the
//! shop service is ever sent.

use super::super::Applet;
use super::Event;
use rt_config::log::log;
use std::ffi::c_void;
use std::sync::Once;

/// Super Kirby Clash and Star Fox wait for the purchased-item notification after account selection and at boot. There are no purchases to
/// announce: every watcher gets the same event, never signalled, for the life of the process.
pub extern "C" fn purchased_event() -> *mut c_void {
    static EVENT: Event = Event::new();
    static BOUND: Once = Once::new();
    BOUND.call_once(|| EVENT.bind());
    EVENT.guest()
}

// The pages. The original starts the shop applet through applet::CreateLibraryApplet, the host has no applet proxy, and the SDK read through
// the null one (sdk+0x38660, Engage's title menu item "DLC"). All return nothing: as if the player closed the shop at once.
macro_rules! pages {
    ($(fn $name:ident() $says:literal;)*) => {$(
        pub extern "C" fn $name() {
            let _applet = Applet::enter(c"shop");
            log(format_args!($says));
        }
    )*};
}
pages! {
    fn add_ons_of_this_game() "ec::ShowShopAddOnContentList (cut)";
    fn add_ons() "ec::ShowShopAddOnContentList (cut): the host has no shop";
    fn information() "ec::ShowShopApplicationInformation (cut): the host has no shop";
    fn subscriptions() "ec::ShowShopSubscriptionList (cut): the host has no shop";
    fn subscription() "ec::ShowShopSubscriptionDetails (cut): the host has no shop";
    fn consumables() "ec::ShowShopConsumableItemList (cut): the host has no shop";
    fn consumable() "ec::ShowShopConsumableItemDetail (cut): the host has no shop";
    fn enter_code() "ec::ShowShopEnterCodeScene (cut): the host has no shop";
    fn products() "ec::ShowShopProductList (cut): the host has no shop";
    fn product() "ec::ShowShopProductDetails (cut): the host has no shop";
}

// The shop service accessor (Unreal's online subsystem: FOnlineSubsystemSwitch::Init of DRAGON QUEST XI S calls InitializeForShopServiceAccessors,
// whose SDK version connects to the ec service, an abort in sm::Initialize at the start of nnMain). The library's init succeeds with nothing to
// set up; an accessor never initializes, so no request is ever sent. The accessor and its async response are stubbed whole: the SDK's destructor
// calls Finalize and aborts unless it succeeds. A response is complete at once and holds nothing.
