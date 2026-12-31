// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_misc.c.
//! The small services of a console for one player with no network: add-on content and the shop, the error applet's Result, the profanity filter,
//! server names, parental controls, GameShare and GameChat. On the real device each goes through IPC or a system applet. What the SDK only computes
//! (hash, util, software Opus) is not taken over.

mod add_on;
mod chat;
mod guests;
mod profanity;
mod shop;

use super::offline::{FAIL, OK, no_profanity, none_1st, none_2nd, nothing, succeed, unavailable};
use super::{Applet, coop::dm_coop_node, on_big_stack, takeovers};
use rt_config::log::{Hex, log};
use std::cell::UnsafeCell;
use std::ffi::{c_int, c_void};

unsafe extern "C" {
    /// `hle_thread.c`: an event of the game's bound to a kernel event.
    fn hle_bind_system_event(event: *mut c_void, autoclear: c_int);
}

/// A SystemEvent of the host's own that a game borrows. It is never signalled.
#[repr(C, align(16))]
struct Event(UnsafeCell<[u8; 0x80]>);
// SAFETY: only the game and the kernel's event table look into it.
unsafe impl Sync for Event {}

impl Event {
    const fn new() -> Self {
        Self(UnsafeCell::new([0; 0x80]))
    }

    fn guest(&'static self) -> *mut c_void {
        self.0.get().cast()
    }

    fn bind(&'static self) {
        // SAFETY: an event's room.
        unsafe { hle_bind_system_event(self.guest(), 0) };
    }
}

/// The game's own event for a change that never comes: bound, and never signalled. A game that polls it with TryWait aborts if it is not
/// initialized.
unsafe extern "C" fn event_never(event: *mut c_void) -> u32 {
    // SAFETY: the game's event.
    unsafe { hle_bind_system_event(event, 0) };
    OK
}

/// A null pointer or a 0 of any width.
extern "C" fn none() -> u64 {
    0
}
extern "C" fn yes() -> u32 {
    1
}

/// The error applet: the host logs the module and the description.
extern "C" fn show_result(result: u32) {
    let _applet = Applet::enter(c"error");
    log(format_args!(
        "err::ShowError Result={} (module {}, description {})",
        Hex(result.into()),
        result & 0x1ff,
        result >> 9 & 0x1fff
    ));
}

/// Parental controls: whether communication with others is allowed. The SDK's own functions connect to the pctl service, which the host never
/// opens (Engage asks on entering a battle map, DRAGON QUEST XI S imports the query). With a co-op node it is, as on a console without parental
/// controls, or a game does not open its local-wireless menu at all; without one, never. No system UI is shown.
extern "C" fn may_communicate() -> u32 {
    u32::from(!dm_coop_node().is_null())
}

// What logs or reads a folder needs more than a game thread's stack: Digimon Story Cyber Sleuth asks for its add-ons from a thread with little
// left (SIGBUS in __vfprintf), and a small one overflowed in the Mii editor's stand-in.
on_big_stack! {
    add_on_count_big "pn_misc_add_on_count_bs" add_on::count;
    add_on_list_big "pn_misc_add_on_list_bs" add_on::list;
    show_lost_big "pn_misc_show_lost_bs" add_on::show_lost;
    show_result_big "pn_misc_show_result_bs" show_result;
    shop_add_ons_of_this_game_big "pn_misc_shop_add_ons_of_this_game_bs" shop::add_ons_of_this_game;
    shop_add_ons_big "pn_misc_shop_add_ons_bs" shop::add_ons;
    shop_information_big "pn_misc_shop_information_bs" shop::information;
    shop_subscriptions_big "pn_misc_shop_subscriptions_bs" shop::subscriptions;
    shop_subscription_big "pn_misc_shop_subscription_bs" shop::subscription;
    shop_consumables_big "pn_misc_shop_consumables_bs" shop::consumables;
    shop_consumable_big "pn_misc_shop_consumable_bs" shop::consumable;
    shop_enter_code_big "pn_misc_shop_enter_code_bs" shop::enter_code;
    shop_products_big "pn_misc_shop_products_bs" shop::products;
    shop_product_big "pn_misc_shop_product_bs" shop::product;
}

// CheckStereoVisionPermission says no: the host has no VR display (pl::BeginVrMode refuses, host_os/pl.rs). The Legend of Zelda: Breath of the
// Wild asks before it turns on the Labo VR mode, clears its flag and stays 2D (as MacNativeGames found on 1.6.0 and 1.9.0).
takeovers! { pn_hle_misc_force:
    c"_ZN2nn3aoc17CountAddOnContentEv" => add_on_count_big, c"add-on content count: length of the owned index list (DM_AOC_DIR)";
    c"_ZN2nn3aoc16ListAddOnContentEPiii" => add_on_list_big, c"add-on content list: the owned index list";
    c"_ZN2nn3aoc31GetAddOnContentListChangedEventEPNS_2os11SystemEventE" => event_never, c"add-on content change event, out of scope; bound to a kernel event, never signalled (the game polls it with TryWait and aborts if it is uninitialized)";
    c"_ZN2nn2ec24ShowShopAddOnContentListEv" => shop_add_ons_of_this_game_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec24InitializePurchasedEventEv" => nothing, c"offline purchased-item queue is empty";
    c"_ZN2nn2ec27InitializeAllPurchasedEventEv" => nothing, c"offline purchased-item queue is empty for every application";
    c"_ZN2nn2ec27InitializeAllPurchasedEventERKNS_13ApplicationIdE" => nothing, c"offline purchased-item queue is empty for this application";
    c"_ZN2nn2ec33InitializePermanentPurchasedEventEv" => nothing, c"offline purchased-item queue is empty (permanent)";
    c"_ZN2nn2ec22FinalizePurchasedEventEv" => nothing, c"offline purchased-item queue has no service session to close";
    c"_ZN2nn2ec17GetPurchasedEventEv" => shop::purchased_event, c"borrow the offline queue's unsignalled event";
    c"_ZN2nn2ec20PopPurchasedItemInfoEPNS0_17PurchasedItemInfoE" => succeed, c"no offline purchases to pop";
    c"_ZN2nn2ec20PopPurchasedItemInfoEPNS0_17PurchasedItemInfoERKNS_7account3UidE" => succeed, c"no user offline purchases to pop";
    c"_ZN2nn2ec20PopPurchasedItemInfoEPNS0_27PurchasedItemInfoForPrivateE" => succeed, c"no private offline purchases to pop";
    c"_ZN2nn2ec24ShowShopAddOnContentListENS_13ApplicationIdE" => shop_add_ons_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec24ShowShopAddOnContentListENS_13ApplicationIdERKNS_7account10UserHandleE" => shop_add_ons_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec24ShowShopAddOnContentListERKNS_7account10UserHandleE" => shop_add_ons_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec30ShowShopApplicationInformationENS_13ApplicationIdE" => shop_information_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec30ShowShopApplicationInformationENS_13ApplicationIdERKNS_7account10UserHandleE" => shop_information_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec24ShowShopSubscriptionListENS_13ApplicationIdE" => shop_subscriptions_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec24ShowShopSubscriptionListENS_13ApplicationIdERKNS_7account10UserHandleE" => shop_subscriptions_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec24ShowShopSubscriptionListENS_13ApplicationIdERKNS0_8CourseIdE" => shop_subscriptions_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec24ShowShopSubscriptionListENS_13ApplicationIdERKNS0_8CourseIdERKNS_7account10UserHandleE" => shop_subscriptions_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec26ShowShopConsumableItemListENS_13ApplicationIdE" => shop_consumables_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec26ShowShopConsumableItemListENS_13ApplicationIdERKNS_7account10UserHandleE" => shop_consumables_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec28ShowShopConsumableItemDetailENS_13ApplicationIdERKNS0_12ConsumableIdENS0_5NsUidE" => shop_consumable_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec28ShowShopConsumableItemDetailENS_13ApplicationIdERKNS0_12ConsumableIdENS0_5NsUidERKNS_7account10UserHandleE" => shop_consumable_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec22ShowShopEnterCodeSceneEv" => shop_enter_code_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec22ShowShopEnterCodeSceneERKNS_7account10UserHandleE" => shop_enter_code_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec22ShowShopProductDetailsENS0_5NsUidE" => shop_product_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec22ShowShopProductDetailsENS0_5NsUidERKNS_7account10UserHandleE" => shop_product_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec19ShowShopProductListEPKNS0_5NsUidEiPKc" => shop_products_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec19ShowShopProductListEPKNS0_5NsUidEiPKcRKNS_7account10UserHandleE" => shop_products_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec30ShowShopApplicationInformationEv" => shop_information_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec30ShowShopApplicationInformationERKNS_7account10UserHandleE" => shop_information_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec24ShowShopSubscriptionListEv" => shop_subscriptions_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec24ShowShopSubscriptionListERKNS_7account10UserHandleE" => shop_subscriptions_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec24ShowShopSubscriptionListERKNS0_8CourseIdE" => shop_subscriptions_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec24ShowShopSubscriptionListERKNS0_8CourseIdERKNS_7account10UserHandleE" => shop_subscriptions_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec26ShowShopConsumableItemListEv" => shop_consumables_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec26ShowShopConsumableItemListERKNS_7account10UserHandleE" => shop_consumables_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec28ShowShopConsumableItemDetailERKNS0_12ConsumableIdENS0_5NsUidE" => shop_consumable_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec28ShowShopConsumableItemDetailERKNS0_12ConsumableIdENS0_5NsUidERKNS_7account10UserHandleE" => shop_consumable_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec27ShowShopSubscriptionDetailsERKNS0_8CourseIdENS0_5NsUidERKNS_7account10UserHandleE" => shop_subscription_big, c"shop applet, out of scope; cut: no-op";
    c"_ZN2nn2ec33InitializeForShopServiceAccessorsEPvm" => succeed, c"shop service accessors' library init (ec service); offline, nothing to set up";
    c"_ZN2nn2ec19ShopServiceAccessorC1Ev" => nothing, c"shop service accessor: no session (cut)";
    c"_ZN2nn2ec19ShopServiceAccessorD1Ev" => nothing, c"shop service accessor: no session to close (cut)";
    c"_ZN2nn2ec19ShopServiceAccessor10InitializeERKNS0_11ShopServiceE" => unavailable, c"shop service accessor: the shop is unavailable offline (cut)";
    c"_ZN2nn2ec19ShopServiceAccessor7RequestEPNS1_13AsyncResponseERKNS_7account3UidENS0_11ShopService6MethodEPKcRKNS1_8PostDataENS_8TimeSpanE" => unavailable, c"shop request: never sent (cut)";
    c"_ZN2nn2ec19ShopServiceAccessor13AsyncResponseC1Ev" => nothing, c"shop async response: no request (cut)";
    c"_ZN2nn2ec19ShopServiceAccessor13AsyncResponseD1Ev" => nothing, c"shop async response: nothing to detach (cut)";
    c"_ZN2nn2ec19ShopServiceAccessor13AsyncResponse7TryWaitEv" => yes, c"shop async response: complete at once (cut)";
    c"_ZN2nn2ec19ShopServiceAccessor13AsyncResponse7GetSizeEPm" => none_2nd::<usize, FAIL>, c"shop async response: no data (cut)";
    c"_ZN2nn2ec19ShopServiceAccessor13AsyncResponse3GetEPvm" => unavailable, c"shop async response: no data (cut)";
    c"_ZN2nn2ec31FinalizeForShopServiceAccessorsEv" => nothing, c"shop service accessors' library finalize: nothing was set up";
    c"_ZN2nn2ec19ShopServiceAccessor13AsyncResponse6CancelEv" => nothing, c"shop async response: nothing to cancel (cut)";
    c"_ZNK2nn2ec19ShopServiceAccessor13AsyncResponse12GetErrorCodeEv" => none, c"shop async response: no error code (cut)";
    c"_ZN2nn3aoc25ShowAddOnContentLostErrorEPKii" => show_lost_big, c"add-on content lost error applet; the host only logs it";
    c"_ZN2nn3err9ShowErrorENS_6ResultE" => show_result_big, c"error display applet; the host prints the module / description number";
    c"_ZN2nn3ngc15ProfanityFilterC1Ev" => profanity::construct, c"profanity filter, the word list is in a system save; the host builds none and gives the object a host vtable";
    c"_ZN2nn3ngc15ProfanityFilterD1Ev" => nothing, c"profanity filter";
    c"_ZN2nn3ngc15ProfanityFilter10InitializeEPvm" => succeed, c"profanity filter init; the host has no word list";
    c"_ZN2nn3ngc15ProfanityFilter17GetContentVersionEv" => profanity::version, c"word list version; the host's empty list is version 1 (0 reads as no filter)";
    c"_ZN2nn3ngc15ProfanityFilter19CheckProfanityWordsEPjjPPKcm" => no_profanity, c"profanity check; never a hit";
    c"_ZN2nn3ngc15ProfanityFilter24MaskProfanityWordsInTextEPiPcj" => none_2nd::<c_int, OK>, c"profanity masking (UTF-8); nothing is masked";
    c"_ZN2nn3ngc15ProfanityFilter24MaskProfanityWordsInTextEPiPtj" => none_2nd::<c_int, OK>, c"profanity masking (UTF-16); nothing is masked";
    c"_ZN2nn3ngc15ProfanityFilter24MaskProfanityWordsInTextEPiPDsj" => none_2nd::<c_int, OK>, c"profanity masking (char16_t); nothing is masked";
    c"_ZN2nn3ngc15ProfanityFilter11SetMaskModeENS1_8MaskModeE" => nothing, c"profanity mask mode; nothing is masked whatever the mode";
    c"_ZN2nn3ngc15ProfanityFilter8FinalizeEv" => nothing, c"profanity filter shutdown; the host mounted no word list";
    c"_ZN2nn3nsd7ResolveEPNS0_4FqdnERKS1_" => unavailable, c"server name resolution, networking out of scope; cut";
    c"_ZN2nn3nsd9ResolveExEPNS0_4FqdnERKS1_" => unavailable, c"server name resolution, networking out of scope; cut";
    c"_ZN2nn4pctl32CheckFreeCommunicationPermissionEb" => may_communicate, c"parental controls · permission to communicate with others, networking out of scope; never, no system UI";
    c"_ZN2nn4pctl25TryBeginFreeCommunicationEb" => may_communicate, c"parental controls · communication with others, networking out of scope; never allowed";
    c"_ZN2nn4pctl26GetStereoVisionRestrictionEv" => succeed, c"parental controls · 3D view restriction; never restricted";
    c"_ZN2nn4pctl26SetStereoVisionRestrictionEb" => nothing, c"parental controls · 3D view restriction; the host does not store it";
    c"_ZN2nn4pctl42ConfirmStereoVisionRestrictionConfigurableEv" => succeed, c"parental controls · whether the 3D view restriction can be changed; yes";
    c"_ZN2nn4pctl53RequestStereoVisionRestrictionConfigurationPermissionEv" => succeed, c"parental controls · permission to change the 3D restriction; granted at once";
    c"_ZN2nn4pctl20EndFreeCommunicationEv" => nothing, c"parental controls · communication with others";
    c"_ZN2nn4pctl28IsFreeCommunicationAvailableEv" => may_communicate, c"parental controls · whether communication with others is available, networking out of scope; never";
    c"_ZN2nn4pctl33CheckAgcPermissionUnderMinimumAgeERKNS_7account3UidE" => succeed, c"parental controls · a user's permission under the minimum age (SDK 22), networking out of scope; never";
    c"_ZN2nn4pctl27CheckStereoVisionPermissionEb" => succeed, c"parental controls · stereoscopic 3D permission; the host has no VR display, not permitted";
    c"_ZN2nn10streamplay21GetRequiredMemorySizeENS0_14StreamPlayTypeENS0_13StreamingModeEi" => guests::memory_size, c"streamplay work memory (stpl:u): one page, the host keeps no state in it";
    c"_ZN2nn10streamplay10InitializeENS0_14StreamPlayTypeENS0_13StreamingModeEPvm" => succeed, c"streamplay (stpl:u): ready, no session";
    c"_ZN2nn10streamplay8FinalizeEv" => nothing, c"streamplay (stpl:u): nothing to release";
    c"_ZN2nn10streamplay24CreateIndividualDisplaysEi" => nothing, c"guest displays: none (no guest)";
    c"_ZN2nn10streamplay25DestroyIndividualDisplaysEv" => nothing, c"guest displays: none (no guest)";
    c"_ZN2nn10streamplay21GetNativeWindowHandleENS0_7GuestIdE" => none, c"guest window: none (no guest)";
    c"_ZN2nn10streamplay30GetConnectionStateChangedEventEv" => guests::state_event, c"streamplay connection state event: bound, never signaled";
    c"_ZN2nn10streamplay18GetConnectionStateEPNS0_15ConnectionStateE" => none_1st::<u32, OK>, c"streamplay connection state: not connected (0)";
    c"_ZN2nn10streamplay29SetSupportedGuestNpadStyleSetENS_4util10BitFlagSetILi32ENS_3hid12NpadStyleTagEEE" => guests::set_styles, c"guest pad styles: kept for the getter";
    c"_ZN2nn10streamplay29GetSupportedGuestNpadStyleSetEv" => guests::styles, c"guest pad styles: what the game set";
    c"_ZN2nn10streamplay23SetGuestNpadJoyHoldTypeENS_3hid15NpadJoyHoldTypeE" => guests::set_hold, c"guest Joy-Con hold type: kept for the getter";
    c"_ZN2nn10streamplay23GetGuestNpadJoyHoldTypeEv" => guests::hold, c"guest Joy-Con hold type: what the game set";
    c"_ZN2nn10streamplay25SetSupportedHidFeatureSetENS_4util10BitFlagSetILi32ENS0_13HidFeatureTagEEE" => nothing, c"guest hid features: no guest";
    c"_ZN2nn10streamplay19GetGuestPadStyleSetERKNS0_10GuestPadIdE" => succeed, c"guest pad style: none (no guest)";
    c"_ZN2nn10streamplay17GetGuestPadStatesEPNS0_13GuestPadStateINS_3hid16NpadFullKeyStateEEEiRKNS0_10GuestPadIdE" => succeed, c"guest pad states: none (no guest)";
    c"_ZN2nn10streamplay17GetGuestPadStatesEPNS0_13GuestPadStateINS_3hid17NpadHandheldStateEEEiRKNS0_10GuestPadIdE" => succeed, c"guest pad states: none (no guest)";
    c"_ZN2nn10streamplay17GetGuestPadStatesEPNS0_13GuestPadStateINS_3hid16NpadJoyDualStateEEEiRKNS0_10GuestPadIdE" => succeed, c"guest pad states: none (no guest)";
    c"_ZN2nn10streamplay17GetGuestPadStatesEPNS0_13GuestPadStateINS_3hid17NpadJoyRightStateEEEiRKNS0_10GuestPadIdE" => succeed, c"guest pad states: none (no guest)";
    c"_ZN2nn10streamplay17GetGuestPadStatesEPNS0_13GuestPadStateINS_3hid16NpadJoyLeftStateEEEiRKNS0_10GuestPadIdE" => succeed, c"guest pad states: none (no guest)";
    c"_ZN2nn10streamplay28GetGuestSixAxisSensorHandlesEPNS0_24GuestSixAxisSensorHandleEiRKNS0_10GuestPadIdENS_4util10BitFlagSetILi32ENS_3hid12NpadStyleTagEEE" => succeed, c"guest six-axis sensors: none (no guest)";
    c"_ZN2nn10streamplay27GetGuestSixAxisSensorStatesEPNS0_23GuestSixAxisSensorStateEiRKNS0_24GuestSixAxisSensorHandleE" => succeed, c"guest six-axis states: none (no guest)";
    c"_ZN2nn10streamplay30GetGuestVibrationDeviceHandlesEPNS0_26GuestVibrationDeviceHandleEiRKNS0_10GuestPadIdENS_4util10BitFlagSetILi32ENS_3hid12NpadStyleTagEEE" => succeed, c"guest vibration devices: none (no guest)";
    c"_ZN2nn10streamplay27GetGuestVibrationDeviceInfoEPNS_3hid19VibrationDeviceInfoERKNS0_26GuestVibrationDeviceHandleE" => none_1st::<u64, OK>, c"guest vibration device info: none (no guest)";
    c"_ZN2nn10streamplay18GetGuestJcmsHandleERKNS0_10GuestPadIdERKNS_3hid8JcmsTypeE" => succeed, c"guest Joy-Con mouse handle: none (no guest)";
    c"_ZN2nn10streamplay18GetGuestJcmsStatesEPNS0_14GuestJcmsStateEiRKNS0_15GuestJcmsHandleE" => succeed, c"guest Joy-Con mouse states: none (no guest)";
    c"_ZN2nn4chat10InitializeEv" => nothing, c"GameChat (chat:u): ready, no chat";
    c"_ZN2nn4chat10IsChattingEv" => succeed, c"GameChat: not chatting";
    c"_ZN2nn4chat20SetScreenSharingModeENS0_17ScreenSharingModeE" => nothing, c"GameChat screen sharing mode: no chat to share with";
    c"_ZN2nn4chat28AttachToRoomInfoChangedEventEPNS_2os11SystemEventE" => event_never, c"GameChat room info change event: bound, never signalled (no chat)";
    c"_ZN2nn4chat13SetSharingKeyERKNS0_10SharingKeyE" => succeed, c"GameChat sharing key: no chat to share with";
    c"_ZN2nn4chat15ClearSharingKeyEv" => succeed, c"GameChat sharing key cleared: no chat";
    c"_ZN2nn4chat11GetRoomInfoEPNS0_8RoomInfoE" => chat::room_info, c"GameChat room: none (no members)";
    c"_ZN2nn4chat13ShowChatStartERKNS_7account3UidE" => succeed, c"GameChat start applet: no chat, closes at once";
    c"_ZN2nn4chat22ShowCameraSharingGuideEv" => succeed, c"GameChat camera sharing guide: no chat, closes at once";
    c"_ZN2nn4chat36ShowLocalCameraConfigurationVersion0ENS0_25CameraImageProcessingModeE" => succeed, c"GameChat camera settings applet: no camera, closes at once";
    c"_ZN2nn4chat46BeginFullScreenWithLocalCameraAvailableSectionEb" => nothing, c"GameChat full-screen camera section: no camera";
    c"_ZN2nn4chat44EndFullScreenWithLocalCameraAvailableSectionEv" => nothing, c"GameChat full-screen camera section: no camera";
    c"_ZN2nn4chat14GetChattingUidEv" => chat::chatting_user, c"GameChat: the chatting user; nobody (a zero Uid)";
    c"_ZN2nn4chat28ShowLocalCameraConfigurationENS0_25CameraImageProcessingModeE" => succeed, c"GameChat camera configuration applet: not shown";
    c"_ZN2nn4chat44GetCameraImageProcessingModeForVirtualCameraEv" => succeed, c"GameChat camera image processing mode: the default";
    c"_ZN2nn4chat22GetRealtimeAudioLevelsEPNS0_10AudioLevelEiPKNS_7account23NetworkServiceAccountIdEi" => succeed, c"GameChat members' audio levels: no members, none written";
    c"_ZN2nn4chat23InitializeVirtualCameraEPNS0_17VirtualCameraTypeE" => succeed, c"GameChat virtual camera: nothing to show it to";
    c"_ZN2nn4chat21FinalizeVirtualCameraEPNS0_17VirtualCameraTypeE" => nothing, c"GameChat virtual camera finalized";
    c"_ZN2nn4chat19EnableVirtualCameraEPNS0_17VirtualCameraTypeE" => succeed, c"GameChat virtual camera enabled: nothing to show it to";
    c"_ZN2nn4chat20DisableVirtualCameraEPNS0_17VirtualCameraTypeE" => succeed, c"GameChat virtual camera disabled";
    c"_ZN2nn4chat43SetVirtualCameraContainPhotographedContentsEPNS0_17VirtualCameraTypeEb" => nothing, c"GameChat virtual camera flag: kept nowhere";
    c"_ZN2nn4chat34GetVirtualCameraNativeWindowHandleEPKNS0_17VirtualCameraTypeE" => chat::virtual_camera_window, c"GameChat virtual camera window: none";
    c"_ZN2nn4chat35CalculateLocalCameraVideoBufferSizeEiii" => chat::camera_size, c"GameChat camera pictures: the host's linear RGBA8 layout";
    c"_ZN2nn4chat36CalculateRemoteCameraVideoBufferSizeEiii" => chat::camera_size, c"GameChat camera pictures: the host's linear RGBA8 layout";
    c"_ZN2nn4chat33InitializeLocalCameraVideoStorageEPNS0_20LocalCameraVideoTypeEiiiPvm" => chat::camera_init, c"GameChat camera storage: black pictures in the game's buffer (no camera)";
    c"_ZN2nn4chat34InitializeRemoteCameraVideoStorageEPNS0_21RemoteCameraVideoTypeEiiiPvm" => chat::camera_init, c"GameChat camera storage: black pictures in the game's buffer (no camera)";
    c"_ZN2nn4chat31FinalizeLocalCameraVideoStorageEPNS0_20LocalCameraVideoTypeE" => chat::camera_release, c"GameChat camera storage released";
    c"_ZN2nn4chat32FinalizeRemoteCameraVideoStorageEPNS0_21RemoteCameraVideoTypeE" => chat::camera_release, c"GameChat camera storage released";
    c"_ZN2nn4chat25GetLocalCameraImageHandleEPKNS0_20LocalCameraVideoTypeEi" => chat::camera_picture, c"GameChat camera picture: a handle the host's nvnNativeImage knows";
    c"_ZN2nn4chat26GetRemoteCameraImageHandleEPKNS0_21RemoteCameraVideoTypeEi" => chat::camera_picture, c"GameChat camera picture: a handle the host's nvnNativeImage knows";
    c"_ZN2nn4chat25StartLocalCameraStreamingEv" => succeed, c"GameChat camera streaming: no camera, nothing streams";
    c"_ZN2nn4chat24StopLocalCameraStreamingEv" => succeed, c"GameChat camera streaming: no camera";
    c"_ZN2nn4chat26StartRemoteCameraStreamingERKNS_7account23NetworkServiceAccountIdE" => succeed, c"GameChat camera streaming: nobody to stream from";
    c"_ZN2nn4chat25StopRemoteCameraStreamingERKNS_7account23NetworkServiceAccountIdE" => succeed, c"GameChat camera streaming: nobody to stream from";
    c"_ZN2nn4chat27RequestNextLocalCameraImageEPNS_2gs16NativeSyncHandleEPNS0_20LocalCameraVideoTypeEiS2_" => chat::camera_next, c"GameChat camera picture: never comes (no camera)";
    c"_ZN2nn4chat28RequestNextRemoteCameraImageEPNS_2gs16NativeSyncHandleEPNS0_21RemoteCameraVideoTypeEiS2_RKNS_7account23NetworkServiceAccountIdE" => chat::camera_next, c"GameChat camera picture: never comes (nobody streams)";
}
