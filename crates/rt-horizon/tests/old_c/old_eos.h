// SPDX-License-Identifier: GPL-3.0-only
// The offline Epic Online Services stand-in as it was in C: engine/host/eos_standin.h, eos_exports.h and hle_eos.c by igawa6, unchanged but for the guard, the
// includes and LOG, which the comparison takes. Only compare_eos.c uses it.
#ifndef OLD_EOS_H
#define OLD_EOS_H
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

enum {
    EOS_R_Success = 0, EOS_R_NoConnection = 1, EOS_R_InvalidUser = 3, EOS_R_InvalidParameters = 10, EOS_R_NotConfigured = 14, EOS_R_AlreadyConfigured = 15, EOS_R_NotFound = 18,
    EOS_R_OperationWillRetry = 19, EOS_R_NoChange = 20, EOS_R_LimitExceeded = 22,
};
enum { EOS_NS_Offline = 1 };      // EOS_ENetworkStatus: Disabled 0, Offline 1, Online 2
enum { EOS_AS_Foreground = 3 };   // EOS_EApplicationStatus: the default active state on all platforms

// The families of eos_exports.h
enum { EK_STUB, EK_ZERO, EK_RELEASE, EK_RESULT, EK_CREATE, EK_ASYNC, EK_NOTIFY, EK_GETIF, EK_SPECIAL };
enum { EF_O4 = 1, EF_CD16 = 2, EF_RETOBJ = 4, EF_RETOK = 8 };   // EK_RESULT: the output is 4 bytes, not a pointer; EK_ASYNC: ClientData at +16 (Mods, DeleteSnapshot), returns a handle, returns EOS_Success
typedef struct { const char *name; uint8_t kind, res, out, flags; } eos_export;
// Every function the Epic Online Services SDK NRO exports (rom:/nro/EOSSDK-Switch-Shipping.nro, 684 EOS_* functions: the copy Hades II ships, which reports SDK 1.17), with the family
// of its offline answer (eos_standin.h). The families follow the C signatures of the SDK's public headers (eos_*.h): an async call is (Handle, Options, ClientData, CompletionDelegate),
// its delegate at x3; a Copy* writes its result through its last pointer; a count, a handle, an ID and an EOS_Bool are returned in x0. The 53 STUB rows are exports with no public
// declaration (the SDK's internal Audio, BroadcastAudio, Mercury, RTCVideo and Switch-only calls, AntiCheatClient_Reserved01): they return 0, as the unimplemented stub did.
// Columns: name (without EOS_), family, the result an EK_RESULT / EK_ASYNC row gives, the argument an EK_RESULT row clears or an EK_CREATE row writes (NO: none), flags.
// Sorted by name (strcmp order): eos_export_find() searches it by halves. t_eos_standin checks the order, the count and each family's answer.
#ifndef DM_EOS_EXPORTS_H
#define DM_EOS_EXPORTS_H
#define NO 0xff
#define E(n, k, r, o, f) {"EOS_" #n, EK_##k, EOS_R_##r, o, f}
static const eos_export eos_exports[] = {
    E(Achievements_AddNotifyAchievementsUnlocked, NOTIFY, Success, NO, 0),
    E(Achievements_AddNotifyAchievementsUnlockedV2, NOTIFY, Success, NO, 0),
    E(Achievements_CopyAchievementDefinitionByAchievementId, RESULT, NotFound, 2, 0),
    E(Achievements_CopyAchievementDefinitionByIndex, RESULT, NotFound, 2, 0),
    E(Achievements_CopyAchievementDefinitionV2ByAchievementId, RESULT, NotFound, 2, 0),
    E(Achievements_CopyAchievementDefinitionV2ByIndex, RESULT, NotFound, 2, 0),
    E(Achievements_CopyPlayerAchievementByAchievementId, RESULT, NotFound, 2, 0),
    E(Achievements_CopyPlayerAchievementByIndex, RESULT, NotFound, 2, 0),
    E(Achievements_CopyUnlockedAchievementByAchievementId, RESULT, NotFound, 2, 0),
    E(Achievements_CopyUnlockedAchievementByIndex, RESULT, NotFound, 2, 0),
    E(Achievements_DefinitionV2_Release, RELEASE, Success, NO, 0),
    E(Achievements_Definition_Release, RELEASE, Success, NO, 0),
    E(Achievements_GetAchievementDefinitionCount, ZERO, Success, NO, 0),
    E(Achievements_GetPlayerAchievementCount, ZERO, Success, NO, 0),
    E(Achievements_GetUnlockedAchievementCount, ZERO, Success, NO, 0),
    E(Achievements_PlayerAchievement_Release, RELEASE, Success, NO, 0),
    E(Achievements_QueryDefinitions, ASYNC, NoConnection, NO, 0),
    E(Achievements_QueryPlayerAchievements, ASYNC, NoConnection, NO, 0),
    E(Achievements_RemoveNotifyAchievementsUnlocked, ZERO, Success, NO, 0),
    E(Achievements_UnlockAchievements, ASYNC, NoConnection, NO, 0),
    E(Achievements_UnlockedAchievement_Release, RELEASE, Success, NO, 0),
    E(ActiveSession_CopyInfo, RESULT, NotFound, 2, 0),
    E(ActiveSession_GetRegisteredPlayerByIndex, ZERO, Success, NO, 0),
    E(ActiveSession_GetRegisteredPlayerCount, ZERO, Success, NO, 0),
    E(ActiveSession_Info_Release, RELEASE, Success, NO, 0),
    E(ActiveSession_Release, RELEASE, Success, NO, 0),
    E(AntiCheatClient_AddExternalIntegrityCatalog, RESULT, Success, NO, 0),
    E(AntiCheatClient_AddNotifyClientIntegrityViolated, NOTIFY, Success, NO, 0),
    E(AntiCheatClient_AddNotifyMessageToPeer, NOTIFY, Success, NO, 0),
    E(AntiCheatClient_AddNotifyMessageToServer, NOTIFY, Success, NO, 0),
    E(AntiCheatClient_AddNotifyPeerActionRequired, NOTIFY, Success, NO, 0),
    E(AntiCheatClient_AddNotifyPeerAuthStatusChanged, NOTIFY, Success, NO, 0),
    E(AntiCheatClient_BeginSession, RESULT, Success, NO, 0),
    E(AntiCheatClient_EndSession, RESULT, Success, NO, 0),
    E(AntiCheatClient_GetProtectMessageOutputLength, RESULT, NotFound, 2, EF_O4),
    E(AntiCheatClient_PollStatus, RESULT, NotFound, NO, 0),
    E(AntiCheatClient_ProtectMessage, RESULT, NoConnection, 3, EF_O4),
    E(AntiCheatClient_ReceiveMessageFromPeer, RESULT, NotFound, NO, 0),
    E(AntiCheatClient_ReceiveMessageFromServer, RESULT, NotFound, NO, 0),
    E(AntiCheatClient_RegisterPeer, RESULT, Success, NO, 0),
    E(AntiCheatClient_RemoveNotifyClientIntegrityViolated, ZERO, Success, NO, 0),
    E(AntiCheatClient_RemoveNotifyMessageToPeer, ZERO, Success, NO, 0),
    E(AntiCheatClient_RemoveNotifyMessageToServer, ZERO, Success, NO, 0),
    E(AntiCheatClient_RemoveNotifyPeerActionRequired, ZERO, Success, NO, 0),
    E(AntiCheatClient_RemoveNotifyPeerAuthStatusChanged, ZERO, Success, NO, 0),
    E(AntiCheatClient_Reserved01, STUB, Success, NO, 0),
    E(AntiCheatClient_UnprotectMessage, RESULT, NoConnection, 3, EF_O4),
    E(AntiCheatClient_UnregisterPeer, RESULT, Success, NO, 0),
    E(AntiCheatServer_AddNotifyClientActionRequired, NOTIFY, Success, NO, 0),
    E(AntiCheatServer_AddNotifyClientAuthStatusChanged, NOTIFY, Success, NO, 0),
    E(AntiCheatServer_AddNotifyMessageToClient, NOTIFY, Success, NO, 0),
    E(AntiCheatServer_BeginSession, RESULT, Success, NO, 0),
    E(AntiCheatServer_EndSession, RESULT, Success, NO, 0),
    E(AntiCheatServer_GetProtectMessageOutputLength, RESULT, NotFound, 2, EF_O4),
    E(AntiCheatServer_LogEvent, RESULT, Success, NO, 0),
    E(AntiCheatServer_LogGameRoundEnd, RESULT, Success, NO, 0),
    E(AntiCheatServer_LogGameRoundStart, RESULT, Success, NO, 0),
    E(AntiCheatServer_LogPlayerDespawn, RESULT, Success, NO, 0),
    E(AntiCheatServer_LogPlayerRevive, RESULT, Success, NO, 0),
    E(AntiCheatServer_LogPlayerSpawn, RESULT, Success, NO, 0),
    E(AntiCheatServer_LogPlayerTakeDamage, RESULT, Success, NO, 0),
    E(AntiCheatServer_LogPlayerTick, RESULT, Success, NO, 0),
    E(AntiCheatServer_LogPlayerUseAbility, RESULT, Success, NO, 0),
    E(AntiCheatServer_LogPlayerUseWeapon, RESULT, Success, NO, 0),
    E(AntiCheatServer_ProtectMessage, RESULT, NoConnection, 3, EF_O4),
    E(AntiCheatServer_ReceiveMessageFromClient, RESULT, NotFound, NO, 0),
    E(AntiCheatServer_RegisterClient, RESULT, Success, NO, 0),
    E(AntiCheatServer_RegisterEvent, RESULT, Success, NO, 0),
    E(AntiCheatServer_RemoveNotifyClientActionRequired, ZERO, Success, NO, 0),
    E(AntiCheatServer_RemoveNotifyClientAuthStatusChanged, ZERO, Success, NO, 0),
    E(AntiCheatServer_RemoveNotifyMessageToClient, ZERO, Success, NO, 0),
    E(AntiCheatServer_SetClientDetails, RESULT, Success, NO, 0),
    E(AntiCheatServer_SetClientNetworkState, RESULT, Success, NO, 0),
    E(AntiCheatServer_SetGameSessionId, RESULT, Success, NO, 0),
    E(AntiCheatServer_UnprotectMessage, RESULT, NoConnection, 3, EF_O4),
    E(AntiCheatServer_UnregisterClient, RESULT, Success, NO, 0),
    E(Audio_CreateNewInputStream, STUB, Success, NO, 0),
    E(Audio_CreateNewOutputStream, STUB, Success, NO, 0),
    E(Audio_DestroyInputStream, STUB, Success, NO, 0),
    E(Audio_DestroyOutputStream, STUB, Success, NO, 0),
    E(Audio_EnableCommunicationsModeOutputDevices, STUB, Success, NO, 0),
    E(Audio_GetInputDeviceInfo, STUB, Success, NO, 0),
    E(Audio_GetInputStreamInfo, STUB, Success, NO, 0),
    E(Audio_GetOutputDeviceInfo, STUB, Success, NO, 0),
    E(Audio_GetOutputStreamInfo, STUB, Success, NO, 0),
    E(Audio_IsInputStreamDeviceDisconnected, STUB, Success, NO, 0),
    E(Audio_IsInputStreamSilent, STUB, Success, NO, 0),
    E(Audio_QueryInputDevices, STUB, Success, NO, 0),
    E(Audio_QueryOutputDevices, STUB, Success, NO, 0),
    E(Audio_RegisterUser, STUB, Success, NO, 0),
    E(Audio_RemoveNotifyDevicesChanged, ZERO, Success, NO, 0),
    E(Audio_SetFeatureEnabledForInputStream, STUB, Success, NO, 0),
    E(Audio_SetNotifyDevicesChanged, STUB, Success, NO, 0),
    E(Audio_StartInputStream, STUB, Success, NO, 0),
    E(Audio_StartOutputStream, STUB, Success, NO, 0),
    E(Audio_StopInputStream, STUB, Success, NO, 0),
    E(Audio_StopOutputStream, STUB, Success, NO, 0),
    E(Audio_UnregisterUser, STUB, Success, NO, 0),
    E(Auth_AddNotifyLoginStatusChanged, NOTIFY, Success, NO, 0),
    E(Auth_CopyIdToken, RESULT, NotFound, 2, 0),
    E(Auth_CopyUserAuthToken, RESULT, NotFound, 3, 0),
    E(Auth_DeletePersistentAuth, ASYNC, NoConnection, NO, 0),
    E(Auth_GetLoggedInAccountByIndex, ZERO, Success, NO, 0),
    E(Auth_GetLoggedInAccountsCount, ZERO, Success, NO, 0),
    E(Auth_GetLoginStatus, ZERO, Success, NO, 0),
    E(Auth_GetMergedAccountByIndex, ZERO, Success, NO, 0),
    E(Auth_GetMergedAccountsCount, ZERO, Success, NO, 0),
    E(Auth_GetSelectedAccountId, RESULT, NotFound, 2, 0),
    E(Auth_IdToken_Release, RELEASE, Success, NO, 0),
    E(Auth_LinkAccount, ASYNC, NoConnection, NO, 0),
    E(Auth_Login, ASYNC, NoConnection, NO, 0),
    E(Auth_Logout, ASYNC, NoConnection, NO, 0),
    E(Auth_QueryIdToken, ASYNC, NoConnection, NO, 0),
    E(Auth_RemoveNotifyLoginStatusChanged, ZERO, Success, NO, 0),
    E(Auth_Token_Release, RELEASE, Success, NO, 0),
    E(Auth_VerifyIdToken, ASYNC, NoConnection, NO, 0),
    E(Auth_VerifyUserAuth, ASYNC, NoConnection, NO, 0),
    E(BeginScopeEvent, STUB, Success, NO, 0),
    E(BroadcastAudio_CreateNewInputStream, STUB, Success, NO, 0),
    E(BroadcastAudio_CreateNewOutputStream, STUB, Success, NO, 0),
    E(BroadcastAudio_DestroyInputStream, STUB, Success, NO, 0),
    E(BroadcastAudio_DestroyOutputStream, STUB, Success, NO, 0),
    E(BroadcastAudio_GetCurrentGainLevel, STUB, Success, NO, 0),
    E(BroadcastAudio_GetCurrentMicAmplitude, STUB, Success, NO, 0),
    E(BroadcastAudio_GetInputStreamInfo, STUB, Success, NO, 0),
    E(BroadcastAudio_GetOutputStreamInfo, STUB, Success, NO, 0),
    E(BroadcastAudio_PushPacketToOutputStream, STUB, Success, NO, 0),
    E(BroadcastAudio_SetEncoderSettings, STUB, Success, NO, 0),
    E(BroadcastAudio_SetMicProcessingSettings, STUB, Success, NO, 0),
    E(BroadcastAudio_StartInputStream, STUB, Success, NO, 0),
    E(BroadcastAudio_StartOutputStream, STUB, Success, NO, 0),
    E(BroadcastAudio_StopInputStream, STUB, Success, NO, 0),
    E(BroadcastAudio_StopOutputStream, STUB, Success, NO, 0),
    E(ByteArray_ToString, RESULT, InvalidParameters, NO, 0),
    E(Connect_AddNotifyAuthExpiration, NOTIFY, Success, NO, 0),
    E(Connect_AddNotifyLoginStatusChanged, NOTIFY, Success, NO, 0),
    E(Connect_CopyIdToken, RESULT, NotFound, 2, 0),
    E(Connect_CopyProductUserExternalAccountByAccountId, RESULT, NotFound, 2, 0),
    E(Connect_CopyProductUserExternalAccountByAccountType, RESULT, NotFound, 2, 0),
    E(Connect_CopyProductUserExternalAccountByIndex, RESULT, NotFound, 2, 0),
    E(Connect_CopyProductUserInfo, RESULT, NotFound, 2, 0),
    E(Connect_CreateDeviceId, ASYNC, NoConnection, NO, 0),
    E(Connect_CreateUser, ASYNC, NoConnection, NO, 0),
    E(Connect_DeleteDeviceId, ASYNC, NoConnection, NO, 0),
    E(Connect_ExternalAccountInfo_Release, RELEASE, Success, NO, 0),
    E(Connect_GetExternalAccountMapping, ZERO, Success, NO, 0),
    E(Connect_GetLoggedInUserByIndex, ZERO, Success, NO, 0),
    E(Connect_GetLoggedInUsersCount, ZERO, Success, NO, 0),
    E(Connect_GetLoginStatus, ZERO, Success, NO, 0),
    E(Connect_GetProductUserExternalAccountCount, ZERO, Success, NO, 0),
    E(Connect_GetProductUserIdMapping, RESULT, NotFound, NO, 0),
    E(Connect_IdToken_Release, RELEASE, Success, NO, 0),
    E(Connect_LinkAccount, ASYNC, NoConnection, NO, 0),
    E(Connect_Login, ASYNC, NoConnection, NO, 0),
    E(Connect_Logout, ASYNC, NoConnection, NO, 0),
    E(Connect_QueryExternalAccountMappings, ASYNC, NoConnection, NO, 0),
    E(Connect_QueryProductUserIdMappings, ASYNC, NoConnection, NO, 0),
    E(Connect_RemoveNotifyAuthExpiration, ZERO, Success, NO, 0),
    E(Connect_RemoveNotifyLoginStatusChanged, ZERO, Success, NO, 0),
    E(Connect_Switch_GetOnlinePlayPermission, RESULT, NoConnection, NO, 0),
    E(Connect_TransferDeviceIdAccount, ASYNC, NoConnection, NO, 0),
    E(Connect_UnlinkAccount, ASYNC, NoConnection, NO, 0),
    E(Connect_VerifyIdToken, ASYNC, NoConnection, NO, 0),
    E(ContinuanceToken_ToString, RESULT, InvalidParameters, NO, 0),
    E(CustomInvites_AcceptRequestToJoin, ASYNC, NoConnection, NO, 0),
    E(CustomInvites_AddNotifyCustomInviteAccepted, NOTIFY, Success, NO, 0),
    E(CustomInvites_AddNotifyCustomInviteReceived, NOTIFY, Success, NO, 0),
    E(CustomInvites_AddNotifyCustomInviteRejected, NOTIFY, Success, NO, 0),
    E(CustomInvites_AddNotifyRequestToJoinAccepted, NOTIFY, Success, NO, 0),
    E(CustomInvites_AddNotifyRequestToJoinReceived, NOTIFY, Success, NO, 0),
    E(CustomInvites_AddNotifyRequestToJoinRejected, NOTIFY, Success, NO, 0),
    E(CustomInvites_AddNotifyRequestToJoinResponseReceived, NOTIFY, Success, NO, 0),
    E(CustomInvites_AddNotifySendCustomNativeInviteRequested, NOTIFY, Success, NO, 0),
    E(CustomInvites_FinalizeInvite, RESULT, Success, NO, 0),
    E(CustomInvites_RejectRequestToJoin, ASYNC, NoConnection, NO, 0),
    E(CustomInvites_RemoveNotifyCustomInviteAccepted, ZERO, Success, NO, 0),
    E(CustomInvites_RemoveNotifyCustomInviteReceived, ZERO, Success, NO, 0),
    E(CustomInvites_RemoveNotifyCustomInviteRejected, ZERO, Success, NO, 0),
    E(CustomInvites_RemoveNotifyRequestToJoinAccepted, ZERO, Success, NO, 0),
    E(CustomInvites_RemoveNotifyRequestToJoinReceived, ZERO, Success, NO, 0),
    E(CustomInvites_RemoveNotifyRequestToJoinRejected, ZERO, Success, NO, 0),
    E(CustomInvites_RemoveNotifyRequestToJoinResponseReceived, ZERO, Success, NO, 0),
    E(CustomInvites_RemoveNotifySendCustomNativeInviteRequested, ZERO, Success, NO, 0),
    E(CustomInvites_SendCustomInvite, ASYNC, NoConnection, NO, 0),
    E(CustomInvites_SendRequestToJoin, ASYNC, NoConnection, NO, 0),
    E(CustomInvites_SetCustomInvite, RESULT, Success, NO, 0),
    E(EApplicationStatus_ToString, SPECIAL, Success, NO, 0),
    E(ENetworkStatus_ToString, SPECIAL, Success, NO, 0),
    E(EResult_IsOperationComplete, SPECIAL, Success, NO, 0),
    E(EResult_ToString, SPECIAL, Success, NO, 0),
    E(Ecom_CatalogItem_Release, RELEASE, Success, NO, 0),
    E(Ecom_CatalogOffer_Release, RELEASE, Success, NO, 0),
    E(Ecom_CatalogRelease_Release, RELEASE, Success, NO, 0),
    E(Ecom_Checkout, ASYNC, NoConnection, NO, 0),
    E(Ecom_CopyEntitlementById, RESULT, NotFound, 2, 0),
    E(Ecom_CopyEntitlementByIndex, RESULT, NotFound, 2, 0),
    E(Ecom_CopyEntitlementByNameAndIndex, RESULT, NotFound, 2, 0),
    E(Ecom_CopyItemById, RESULT, NotFound, 2, 0),
    E(Ecom_CopyItemImageInfoByIndex, RESULT, NotFound, 2, 0),
    E(Ecom_CopyItemReleaseByIndex, RESULT, NotFound, 2, 0),
    E(Ecom_CopyLastRedeemedEntitlementByIndex, RESULT, NotFound, NO, 0),
    E(Ecom_CopyOfferById, RESULT, NotFound, 2, 0),
    E(Ecom_CopyOfferByIndex, RESULT, NotFound, 2, 0),
    E(Ecom_CopyOfferImageInfoByIndex, RESULT, NotFound, 2, 0),
    E(Ecom_CopyOfferItemByIndex, RESULT, NotFound, 2, 0),
    E(Ecom_CopyTransactionById, RESULT, NotFound, 2, 0),
    E(Ecom_CopyTransactionByIndex, RESULT, NotFound, 2, 0),
    E(Ecom_Entitlement_Release, RELEASE, Success, NO, 0),
    E(Ecom_GetEntitlementsByNameCount, ZERO, Success, NO, 0),
    E(Ecom_GetEntitlementsCount, ZERO, Success, NO, 0),
    E(Ecom_GetItemImageInfoCount, ZERO, Success, NO, 0),
    E(Ecom_GetItemReleaseCount, ZERO, Success, NO, 0),
    E(Ecom_GetLastRedeemedEntitlementsCount, ZERO, Success, NO, 0),
    E(Ecom_GetOfferCount, ZERO, Success, NO, 0),
    E(Ecom_GetOfferImageInfoCount, ZERO, Success, NO, 0),
    E(Ecom_GetOfferItemCount, ZERO, Success, NO, 0),
    E(Ecom_GetTransactionCount, ZERO, Success, NO, 0),
    E(Ecom_KeyImageInfo_Release, RELEASE, Success, NO, 0),
    E(Ecom_QueryEntitlementToken, ASYNC, NoConnection, NO, 0),
    E(Ecom_QueryEntitlements, ASYNC, NoConnection, NO, 0),
    E(Ecom_QueryOffers, ASYNC, NoConnection, NO, 0),
    E(Ecom_QueryOwnership, ASYNC, NoConnection, NO, 0),
    E(Ecom_QueryOwnershipBySandboxIds, ASYNC, NoConnection, NO, 0),
    E(Ecom_QueryOwnershipToken, ASYNC, NoConnection, NO, 0),
    E(Ecom_RedeemEntitlements, ASYNC, NoConnection, NO, 0),
    E(Ecom_Transaction_CopyEntitlementByIndex, RESULT, NotFound, 2, 0),
    E(Ecom_Transaction_GetEntitlementsCount, ZERO, Success, NO, 0),
    E(Ecom_Transaction_GetTransactionId, RESULT, NotFound, NO, 0),
    E(Ecom_Transaction_Release, RELEASE, Success, NO, 0),
    E(EndScopeEvent, STUB, Success, NO, 0),
    E(EpicAccountId_FromString, ZERO, Success, NO, 0),
    E(EpicAccountId_IsValid, ZERO, Success, NO, 0),
    E(EpicAccountId_ToString, RESULT, InvalidParameters, NO, 0),
    E(Friends_AcceptInvite, ASYNC, NoConnection, NO, 0),
    E(Friends_AddNotifyBlockedUsersUpdate, NOTIFY, Success, NO, 0),
    E(Friends_AddNotifyFriendsUpdate, NOTIFY, Success, NO, 0),
    E(Friends_GetBlockedUserAtIndex, ZERO, Success, NO, 0),
    E(Friends_GetBlockedUsersCount, ZERO, Success, NO, 0),
    E(Friends_GetFriendAtIndex, ZERO, Success, NO, 0),
    E(Friends_GetFriendsCount, ZERO, Success, NO, 0),
    E(Friends_GetStatus, ZERO, Success, NO, 0),
    E(Friends_QueryFriends, ASYNC, NoConnection, NO, 0),
    E(Friends_RejectInvite, ASYNC, NoConnection, NO, 0),
    E(Friends_RemoveNotifyBlockedUsersUpdate, ZERO, Success, NO, 0),
    E(Friends_RemoveNotifyFriendsUpdate, ZERO, Success, NO, 0),
    E(Friends_SendInvite, ASYNC, NoConnection, NO, 0),
    E(GetVersion, SPECIAL, Success, NO, 0),
    E(Initialize, SPECIAL, Success, NO, 0),
    E(IntegratedPlatformOptionsContainer_Add, RESULT, Success, NO, 0),
    E(IntegratedPlatformOptionsContainer_Release, RELEASE, Success, NO, 0),
    E(IntegratedPlatform_AddNotifyUserLoginStatusChanged, NOTIFY, Success, NO, 0),
    E(IntegratedPlatform_ClearUserPreLogoutCallback, ZERO, Success, NO, 0),
    E(IntegratedPlatform_CreateIntegratedPlatformOptionsContainer, CREATE, Success, 1, 0),
    E(IntegratedPlatform_FinalizeDeferredUserLogout, RESULT, Success, NO, 0),
    E(IntegratedPlatform_RemoveNotifyUserLoginStatusChanged, ZERO, Success, NO, 0),
    E(IntegratedPlatform_SetUserLoginStatus, RESULT, Success, NO, 0),
    E(IntegratedPlatform_SetUserPreLogoutCallback, RESULT, Success, NO, 0),
    E(KWS_AddNotifyPermissionsUpdateReceived, NOTIFY, Success, NO, 0),
    E(KWS_CopyPermissionByIndex, RESULT, NotFound, 2, 0),
    E(KWS_CreateUser, ASYNC, NoConnection, NO, 0),
    E(KWS_GetPermissionByKey, RESULT, NotFound, NO, 0),
    E(KWS_GetPermissionsCount, ZERO, Success, NO, 0),
    E(KWS_PermissionStatus_Release, RELEASE, Success, NO, 0),
    E(KWS_QueryAgeGate, ASYNC, NoConnection, NO, 0),
    E(KWS_QueryPermissions, ASYNC, NoConnection, NO, 0),
    E(KWS_RemoveNotifyPermissionsUpdateReceived, ZERO, Success, NO, 0),
    E(KWS_RequestPermissions, ASYNC, NoConnection, NO, 0),
    E(KWS_UpdateParentEmail, ASYNC, NoConnection, NO, 0),
    E(Leaderboards_CopyLeaderboardDefinitionByIndex, RESULT, NotFound, 2, 0),
    E(Leaderboards_CopyLeaderboardDefinitionByLeaderboardId, RESULT, NotFound, 2, 0),
    E(Leaderboards_CopyLeaderboardRecordByIndex, RESULT, NotFound, 2, 0),
    E(Leaderboards_CopyLeaderboardRecordByUserId, RESULT, NotFound, 2, 0),
    E(Leaderboards_CopyLeaderboardUserScoreByIndex, RESULT, NotFound, 2, 0),
    E(Leaderboards_CopyLeaderboardUserScoreByUserId, RESULT, NotFound, 2, 0),
    E(Leaderboards_Definition_Release, RELEASE, Success, NO, 0),
    E(Leaderboards_GetLeaderboardDefinitionCount, ZERO, Success, NO, 0),
    E(Leaderboards_GetLeaderboardRecordCount, ZERO, Success, NO, 0),
    E(Leaderboards_GetLeaderboardUserScoreCount, ZERO, Success, NO, 0),
    E(Leaderboards_LeaderboardDefinition_Release, RELEASE, Success, NO, 0),
    E(Leaderboards_LeaderboardRecord_Release, RELEASE, Success, NO, 0),
    E(Leaderboards_LeaderboardUserScore_Release, RELEASE, Success, NO, 0),
    E(Leaderboards_QueryLeaderboardDefinitions, ASYNC, NoConnection, NO, 0),
    E(Leaderboards_QueryLeaderboardRanks, ASYNC, NoConnection, NO, 0),
    E(Leaderboards_QueryLeaderboardUserScores, ASYNC, NoConnection, NO, 0),
    E(LobbyDetails_CopyAttributeByIndex, RESULT, NotFound, 2, 0),
    E(LobbyDetails_CopyAttributeByKey, RESULT, NotFound, 2, 0),
    E(LobbyDetails_CopyInfo, RESULT, NotFound, 2, 0),
    E(LobbyDetails_CopyMemberAttributeByIndex, RESULT, NotFound, 2, 0),
    E(LobbyDetails_CopyMemberAttributeByKey, RESULT, NotFound, 2, 0),
    E(LobbyDetails_CopyMemberInfo, RESULT, NotFound, 2, 0),
    E(LobbyDetails_GetAttributeCount, ZERO, Success, NO, 0),
    E(LobbyDetails_GetLobbyOwner, ZERO, Success, NO, 0),
    E(LobbyDetails_GetMemberAttributeCount, ZERO, Success, NO, 0),
    E(LobbyDetails_GetMemberByIndex, ZERO, Success, NO, 0),
    E(LobbyDetails_GetMemberCount, ZERO, Success, NO, 0),
    E(LobbyDetails_Info_Release, RELEASE, Success, NO, 0),
    E(LobbyDetails_MemberInfo_Release, RELEASE, Success, NO, 0),
    E(LobbyDetails_Release, RELEASE, Success, NO, 0),
    E(LobbyModification_AddAttribute, RESULT, Success, NO, 0),
    E(LobbyModification_AddMemberAttribute, RESULT, Success, NO, 0),
    E(LobbyModification_Release, RELEASE, Success, NO, 0),
    E(LobbyModification_RemoveAttribute, RESULT, Success, NO, 0),
    E(LobbyModification_RemoveMemberAttribute, RESULT, Success, NO, 0),
    E(LobbyModification_SetAllowedPlatformIds, RESULT, Success, NO, 0),
    E(LobbyModification_SetBucketId, RESULT, Success, NO, 0),
    E(LobbyModification_SetInvitesAllowed, RESULT, Success, NO, 0),
    E(LobbyModification_SetMaxMembers, RESULT, Success, NO, 0),
    E(LobbyModification_SetPermissionLevel, RESULT, Success, NO, 0),
    E(LobbySearch_CopySearchResultByIndex, RESULT, NotFound, 2, 0),
    E(LobbySearch_Find, ASYNC, NoConnection, NO, 0),
    E(LobbySearch_GetSearchResultCount, ZERO, Success, NO, 0),
    E(LobbySearch_Release, RELEASE, Success, NO, 0),
    E(LobbySearch_RemoveParameter, RESULT, Success, NO, 0),
    E(LobbySearch_SetLobbyId, RESULT, Success, NO, 0),
    E(LobbySearch_SetMaxResults, RESULT, Success, NO, 0),
    E(LobbySearch_SetParameter, RESULT, Success, NO, 0),
    E(LobbySearch_SetTargetUserId, RESULT, Success, NO, 0),
    E(Lobby_AddNotifyJoinLobbyAccepted, NOTIFY, Success, NO, 0),
    E(Lobby_AddNotifyLeaveLobbyRequested, NOTIFY, Success, NO, 0),
    E(Lobby_AddNotifyLobbyInviteAccepted, NOTIFY, Success, NO, 0),
    E(Lobby_AddNotifyLobbyInviteReceived, NOTIFY, Success, NO, 0),
    E(Lobby_AddNotifyLobbyInviteRejected, NOTIFY, Success, NO, 0),
    E(Lobby_AddNotifyLobbyMemberStatusReceived, NOTIFY, Success, NO, 0),
    E(Lobby_AddNotifyLobbyMemberUpdateReceived, NOTIFY, Success, NO, 0),
    E(Lobby_AddNotifyLobbyUpdateReceived, NOTIFY, Success, NO, 0),
    E(Lobby_AddNotifyRTCRoomConnectionChanged, NOTIFY, Success, NO, 0),
    E(Lobby_AddNotifySendLobbyNativeInviteRequested, NOTIFY, Success, NO, 0),
    E(Lobby_Attribute_Release, RELEASE, Success, NO, 0),
    E(Lobby_CopyLobbyDetailsHandle, RESULT, NotFound, 2, 0),
    E(Lobby_CopyLobbyDetailsHandleByInviteId, RESULT, NotFound, 2, 0),
    E(Lobby_CopyLobbyDetailsHandleByUiEventId, RESULT, NotFound, 2, 0),
    E(Lobby_CreateLobby, ASYNC, NoConnection, NO, 0),
    E(Lobby_CreateLobbySearch, CREATE, Success, 2, 0),
    E(Lobby_DestroyLobby, ASYNC, NoConnection, NO, 0),
    E(Lobby_GetConnectString, RESULT, NotFound, NO, 0),
    E(Lobby_GetInviteCount, ZERO, Success, NO, 0),
    E(Lobby_GetInviteIdByIndex, RESULT, NotFound, NO, 0),
    E(Lobby_GetRTCRoomName, RESULT, NotFound, NO, 0),
    E(Lobby_HardMuteMember, ASYNC, NoConnection, NO, 0),
    E(Lobby_IsRTCRoomConnected, RESULT, NotFound, 2, EF_O4),
    E(Lobby_JoinLobby, ASYNC, NoConnection, NO, 0),
    E(Lobby_JoinLobbyById, ASYNC, NoConnection, NO, 0),
    E(Lobby_JoinRTCRoom, ASYNC, NoConnection, NO, 0),
    E(Lobby_KickMember, ASYNC, NoConnection, NO, 0),
    E(Lobby_LeaveLobby, ASYNC, NoConnection, NO, 0),
    E(Lobby_LeaveRTCRoom, ASYNC, NoConnection, NO, 0),
    E(Lobby_ParseConnectString, RESULT, InvalidParameters, NO, 0),
    E(Lobby_PromoteMember, ASYNC, NoConnection, NO, 0),
    E(Lobby_QueryInvites, ASYNC, NoConnection, NO, 0),
    E(Lobby_RejectInvite, ASYNC, NoConnection, NO, 0),
    E(Lobby_RemoveNotifyJoinLobbyAccepted, ZERO, Success, NO, 0),
    E(Lobby_RemoveNotifyLeaveLobbyRequested, ZERO, Success, NO, 0),
    E(Lobby_RemoveNotifyLobbyInviteAccepted, ZERO, Success, NO, 0),
    E(Lobby_RemoveNotifyLobbyInviteReceived, ZERO, Success, NO, 0),
    E(Lobby_RemoveNotifyLobbyInviteRejected, ZERO, Success, NO, 0),
    E(Lobby_RemoveNotifyLobbyMemberStatusReceived, ZERO, Success, NO, 0),
    E(Lobby_RemoveNotifyLobbyMemberUpdateReceived, ZERO, Success, NO, 0),
    E(Lobby_RemoveNotifyLobbyUpdateReceived, ZERO, Success, NO, 0),
    E(Lobby_RemoveNotifyRTCRoomConnectionChanged, ZERO, Success, NO, 0),
    E(Lobby_RemoveNotifySendLobbyNativeInviteRequested, ZERO, Success, NO, 0),
    E(Lobby_SendInvite, ASYNC, NoConnection, NO, 0),
    E(Lobby_UpdateLobby, ASYNC, NoConnection, NO, 0),
    E(Lobby_UpdateLobbyModification, RESULT, NotFound, 2, 0),
    E(Logging_SetCallback, RESULT, Success, NO, 0),
    E(Logging_SetLogLevel, RESULT, Success, NO, 0),
    E(Mercury_Initialize, STUB, Success, NO, 0),
    E(Mercury_Shutdown, STUB, Success, NO, 0),
    E(Mercury_Tick, STUB, Success, NO, 0),
    E(Metrics_BeginPlayerSession, RESULT, Success, NO, 0),
    E(Metrics_EndPlayerSession, RESULT, Success, NO, 0),
    E(Mods_CopyModInfo, RESULT, NotFound, 2, 0),
    E(Mods_EnumerateMods, ASYNC, NoConnection, NO, EF_CD16),
    E(Mods_InstallMod, ASYNC, NoConnection, NO, EF_CD16),
    E(Mods_ModInfo_Release, RELEASE, Success, NO, 0),
    E(Mods_UninstallMod, ASYNC, NoConnection, NO, EF_CD16),
    E(Mods_UpdateMod, ASYNC, NoConnection, NO, EF_CD16),
    E(P2P_AcceptConnection, RESULT, Success, NO, 0),
    E(P2P_AddNotifyIncomingPacketQueueFull, NOTIFY, Success, NO, 0),
    E(P2P_AddNotifyPeerConnectionClosed, NOTIFY, Success, NO, 0),
    E(P2P_AddNotifyPeerConnectionEstablished, NOTIFY, Success, NO, 0),
    E(P2P_AddNotifyPeerConnectionInterrupted, NOTIFY, Success, NO, 0),
    E(P2P_AddNotifyPeerConnectionRequest, NOTIFY, Success, NO, 0),
    E(P2P_ClearPacketQueue, RESULT, Success, NO, 0),
    E(P2P_CloseConnection, RESULT, Success, NO, 0),
    E(P2P_CloseConnections, RESULT, Success, NO, 0),
    E(P2P_GetNATType, RESULT, NotFound, NO, 0),
    E(P2P_GetNextReceivedPacketSize, RESULT, NotFound, 2, EF_O4),
    E(P2P_GetPacketQueueInfo, RESULT, NotFound, NO, 0),
    E(P2P_GetPortRange, RESULT, NotFound, NO, 0),
    E(P2P_GetRelayControl, RESULT, NotFound, NO, 0),
    E(P2P_QueryNATType, ASYNC, NoConnection, NO, 0),
    E(P2P_ReceivePacket, RESULT, NotFound, 2, 0),
    E(P2P_RemoveNotifyIncomingPacketQueueFull, ZERO, Success, NO, 0),
    E(P2P_RemoveNotifyPeerConnectionClosed, ZERO, Success, NO, 0),
    E(P2P_RemoveNotifyPeerConnectionEstablished, ZERO, Success, NO, 0),
    E(P2P_RemoveNotifyPeerConnectionInterrupted, ZERO, Success, NO, 0),
    E(P2P_RemoveNotifyPeerConnectionRequest, ZERO, Success, NO, 0),
    E(P2P_SendPacket, RESULT, NoConnection, NO, 0),
    E(P2P_SetPacketQueueSize, RESULT, Success, NO, 0),
    E(P2P_SetPortRange, RESULT, Success, NO, 0),
    E(P2P_SetRelayControl, RESULT, Success, NO, 0),
    E(Platform_CheckForLauncherAndRestart, RESULT, NoChange, NO, 0),
    E(Platform_Create, SPECIAL, Success, NO, 0),
    E(Platform_GetAchievementsInterface, GETIF, Success, NO, 0),
    E(Platform_GetActiveCountryCode, RESULT, NotFound, NO, 0),
    E(Platform_GetActiveLocaleCode, RESULT, NotFound, NO, 0),
    E(Platform_GetAntiCheatClientInterface, GETIF, Success, NO, 0),
    E(Platform_GetAntiCheatServerInterface, GETIF, Success, NO, 0),
    E(Platform_GetApplicationStatus, SPECIAL, Success, NO, 0),
    E(Platform_GetAuthInterface, GETIF, Success, NO, 0),
    E(Platform_GetConnectInterface, GETIF, Success, NO, 0),
    E(Platform_GetCustomInvitesInterface, GETIF, Success, NO, 0),
    E(Platform_GetDesktopCrossplayStatus, RESULT, NotFound, NO, 0),
    E(Platform_GetEcomInterface, GETIF, Success, NO, 0),
    E(Platform_GetFriendsInterface, GETIF, Success, NO, 0),
    E(Platform_GetIntegratedPlatformInterface, GETIF, Success, NO, 0),
    E(Platform_GetKWSInterface, GETIF, Success, NO, 0),
    E(Platform_GetLeaderboardsInterface, GETIF, Success, NO, 0),
    E(Platform_GetLobbyInterface, GETIF, Success, NO, 0),
    E(Platform_GetMetricsInterface, GETIF, Success, NO, 0),
    E(Platform_GetModsInterface, GETIF, Success, NO, 0),
    E(Platform_GetNetworkStatus, SPECIAL, Success, NO, 0),
    E(Platform_GetOverrideCountryCode, RESULT, NotFound, NO, 0),
    E(Platform_GetOverrideLocaleCode, RESULT, NotFound, NO, 0),
    E(Platform_GetP2PInterface, GETIF, Success, NO, 0),
    E(Platform_GetPlayerDataStorageInterface, GETIF, Success, NO, 0),
    E(Platform_GetPresenceInterface, GETIF, Success, NO, 0),
    E(Platform_GetProgressionSnapshotInterface, GETIF, Success, NO, 0),
    E(Platform_GetRTCAdminInterface, GETIF, Success, NO, 0),
    E(Platform_GetRTCInterface, GETIF, Success, NO, 0),
    E(Platform_GetReportsInterface, GETIF, Success, NO, 0),
    E(Platform_GetSanctionsInterface, GETIF, Success, NO, 0),
    E(Platform_GetSessionsInterface, GETIF, Success, NO, 0),
    E(Platform_GetStatsInterface, GETIF, Success, NO, 0),
    E(Platform_GetTitleStorageInterface, GETIF, Success, NO, 0),
    E(Platform_GetUIInterface, GETIF, Success, NO, 0),
    E(Platform_GetUserInfoInterface, GETIF, Success, NO, 0),
    E(Platform_Release, SPECIAL, Success, NO, 0),
    E(Platform_SetApplicationStatus, RESULT, Success, NO, 0),
    E(Platform_SetNetworkStatus, RESULT, Success, NO, 0),
    E(Platform_SetOverrideCountryCode, RESULT, Success, NO, 0),
    E(Platform_SetOverrideLocaleCode, RESULT, Success, NO, 0),
    E(Platform_Switch_ManagedByApplicationNotificationMessages, STUB, Success, NO, 0),
    E(Platform_Switch_SetNintendoAccountMapping, STUB, Success, NO, 0),
    E(Platform_Switch_SetNintendoProductUserIdMapping, STUB, Success, NO, 0),
    E(Platform_Tick, SPECIAL, Success, NO, 0),
    E(PlayerDataStorageFileTransferRequest_CancelRequest, RESULT, Success, NO, 0),
    E(PlayerDataStorageFileTransferRequest_GetFileRequestState, RESULT, NoConnection, NO, 0),
    E(PlayerDataStorageFileTransferRequest_GetFilename, RESULT, NotFound, 3, EF_O4),
    E(PlayerDataStorageFileTransferRequest_Release, RELEASE, Success, NO, 0),
    E(PlayerDataStorage_CopyFileMetadataAtIndex, RESULT, NotFound, 2, 0),
    E(PlayerDataStorage_CopyFileMetadataByFilename, RESULT, NotFound, 2, 0),
    E(PlayerDataStorage_DeleteCache, ASYNC, Success, NO, EF_RETOK),
    E(PlayerDataStorage_DeleteFile, ASYNC, NoConnection, NO, 0),
    E(PlayerDataStorage_DuplicateFile, ASYNC, NoConnection, NO, 0),
    E(PlayerDataStorage_FileMetadata_Release, RELEASE, Success, NO, 0),
    E(PlayerDataStorage_GetFileMetadataCount, RESULT, NotFound, 2, EF_O4),
    E(PlayerDataStorage_QueryFile, ASYNC, NoConnection, NO, 0),
    E(PlayerDataStorage_QueryFileList, ASYNC, NoConnection, NO, 0),
    E(PlayerDataStorage_ReadFile, ASYNC, NoConnection, NO, EF_RETOBJ),
    E(PlayerDataStorage_WriteFile, ASYNC, NoConnection, NO, EF_RETOBJ),
    E(PresenceModification_DeleteData, RESULT, Success, NO, 0),
    E(PresenceModification_Release, RELEASE, Success, NO, 0),
    E(PresenceModification_SetData, RESULT, Success, NO, 0),
    E(PresenceModification_SetJoinInfo, RESULT, Success, NO, 0),
    E(PresenceModification_SetRawRichText, RESULT, Success, NO, 0),
    E(PresenceModification_SetStatus, RESULT, Success, NO, 0),
    E(Presence_AddNotifyJoinGameAccepted, NOTIFY, Success, NO, 0),
    E(Presence_AddNotifyOnPresenceChanged, NOTIFY, Success, NO, 0),
    E(Presence_CopyPresence, RESULT, NotFound, 2, 0),
    E(Presence_CreatePresenceModification, CREATE, Success, 2, 0),
    E(Presence_GetJoinInfo, RESULT, NotFound, NO, 0),
    E(Presence_HasPresence, ZERO, Success, NO, 0),
    E(Presence_Info_Release, RELEASE, Success, NO, 0),
    E(Presence_QueryPresence, ASYNC, NoConnection, NO, 0),
    E(Presence_RemoveNotifyJoinGameAccepted, ZERO, Success, NO, 0),
    E(Presence_RemoveNotifyOnPresenceChanged, ZERO, Success, NO, 0),
    E(Presence_SetPresence, ASYNC, NoConnection, NO, 0),
    E(ProductUserId_FromString, ZERO, Success, NO, 0),
    E(ProductUserId_IsValid, ZERO, Success, NO, 0),
    E(ProductUserId_ToString, RESULT, InvalidParameters, NO, 0),
    E(ProgressionSnapshot_AddProgression, RESULT, Success, NO, 0),
    E(ProgressionSnapshot_BeginSnapshot, RESULT, NoConnection, 2, EF_O4),
    E(ProgressionSnapshot_DeleteSnapshot, ASYNC, NoConnection, NO, EF_CD16),
    E(ProgressionSnapshot_EndSnapshot, RESULT, Success, NO, 0),
    E(ProgressionSnapshot_SubmitSnapshot, ASYNC, NoConnection, NO, 0),
    E(RTCAdmin_CopyUserTokenByIndex, RESULT, NotFound, 2, 0),
    E(RTCAdmin_CopyUserTokenByUserId, RESULT, NotFound, 2, 0),
    E(RTCAdmin_Kick, ASYNC, NoConnection, NO, 0),
    E(RTCAdmin_QueryJoinRoomToken, ASYNC, NoConnection, NO, 0),
    E(RTCAdmin_SetParticipantHardMute, ASYNC, NoConnection, NO, 0),
    E(RTCAdmin_UserToken_Release, RELEASE, Success, NO, 0),
    E(RTCAudio_AddNotifyAudioBeforeRender, NOTIFY, Success, NO, 0),
    E(RTCAudio_AddNotifyAudioBeforeSend, NOTIFY, Success, NO, 0),
    E(RTCAudio_AddNotifyAudioDevicesChanged, NOTIFY, Success, NO, 0),
    E(RTCAudio_AddNotifyAudioInputState, NOTIFY, Success, NO, 0),
    E(RTCAudio_AddNotifyAudioOutputState, NOTIFY, Success, NO, 0),
    E(RTCAudio_AddNotifyParticipantUpdated, NOTIFY, Success, NO, 0),
    E(RTCAudio_CopyInputDeviceInformationByIndex, RESULT, NotFound, 2, 0),
    E(RTCAudio_CopyOutputDeviceInformationByIndex, RESULT, NotFound, 2, 0),
    E(RTCAudio_GetAudioInputDeviceByIndex, ZERO, Success, NO, 0),
    E(RTCAudio_GetAudioInputDevicesCount, ZERO, Success, NO, 0),
    E(RTCAudio_GetAudioOutputDeviceByIndex, ZERO, Success, NO, 0),
    E(RTCAudio_GetAudioOutputDevicesCount, ZERO, Success, NO, 0),
    E(RTCAudio_GetInputDevicesCount, ZERO, Success, NO, 0),
    E(RTCAudio_GetOutputDevicesCount, ZERO, Success, NO, 0),
    E(RTCAudio_InputDeviceInformation_Release, RELEASE, Success, NO, 0),
    E(RTCAudio_OutputDeviceInformation_Release, RELEASE, Success, NO, 0),
    E(RTCAudio_QueryInputDevicesInformation, ASYNC, NoConnection, NO, 0),
    E(RTCAudio_QueryOutputDevicesInformation, ASYNC, NoConnection, NO, 0),
    E(RTCAudio_RegisterPlatformAudioUser, RESULT, Success, NO, 0),
    E(RTCAudio_RegisterPlatformUser, ASYNC, NoConnection, NO, 0),
    E(RTCAudio_RemoveNotifyAudioBeforeRender, ZERO, Success, NO, 0),
    E(RTCAudio_RemoveNotifyAudioBeforeSend, ZERO, Success, NO, 0),
    E(RTCAudio_RemoveNotifyAudioDevicesChanged, ZERO, Success, NO, 0),
    E(RTCAudio_RemoveNotifyAudioInputState, ZERO, Success, NO, 0),
    E(RTCAudio_RemoveNotifyAudioOutputState, ZERO, Success, NO, 0),
    E(RTCAudio_RemoveNotifyParticipantUpdated, ZERO, Success, NO, 0),
    E(RTCAudio_SendAudio, RESULT, NoConnection, NO, 0),
    E(RTCAudio_SetAudioInputSettings, RESULT, Success, NO, 0),
    E(RTCAudio_SetAudioOutputSettings, RESULT, Success, NO, 0),
    E(RTCAudio_SetInputDeviceSettings, ASYNC, NoConnection, NO, 0),
    E(RTCAudio_SetOutputDeviceSettings, ASYNC, NoConnection, NO, 0),
    E(RTCAudio_SetPosition, STUB, Success, NO, 0),
    E(RTCAudio_UnregisterPlatformAudioUser, RESULT, Success, NO, 0),
    E(RTCAudio_UnregisterPlatformUser, ASYNC, NoConnection, NO, 0),
    E(RTCAudio_UpdateParticipantVolume, ASYNC, NoConnection, NO, 0),
    E(RTCAudio_UpdateReceiving, ASYNC, NoConnection, NO, 0),
    E(RTCAudio_UpdateReceivingVolume, ASYNC, NoConnection, NO, 0),
    E(RTCAudio_UpdateSending, ASYNC, NoConnection, NO, 0),
    E(RTCAudio_UpdateSendingVolume, ASYNC, NoConnection, NO, 0),
    E(RTCData_AddNotifyDataReceived, NOTIFY, Success, NO, 0),
    E(RTCData_AddNotifyParticipantUpdated, NOTIFY, Success, NO, 0),
    E(RTCData_RemoveNotifyDataReceived, ZERO, Success, NO, 0),
    E(RTCData_RemoveNotifyParticipantUpdated, ZERO, Success, NO, 0),
    E(RTCData_SendData, RESULT, NoConnection, NO, 0),
    E(RTCData_UpdateReceiving, ASYNC, NoConnection, NO, 0),
    E(RTCData_UpdateSending, ASYNC, NoConnection, NO, 0),
    E(RTCVideo_AddNotifyParticipantUpdated, NOTIFY, Success, NO, 0),
    E(RTCVideo_AddNotifyVideoReceived, NOTIFY, Success, NO, 0),
    E(RTCVideo_CreateOutgoingVideoFrameFormat, STUB, Success, NO, 0),
    E(RTCVideo_RemoveNotifyParticipantUpdated, ZERO, Success, NO, 0),
    E(RTCVideo_RemoveNotifyVideoReceived, ZERO, Success, NO, 0),
    E(RTCVideo_SendVideo, STUB, Success, NO, 0),
    E(RTCVideo_SetAdaptVideoFrameCallback, STUB, Success, NO, 0),
    E(RTCVideo_SetVideoAllocationCallback, STUB, Success, NO, 0),
    E(RTCVideo_SetVideoReleaseCallback, STUB, Success, NO, 0),
    E(RTCVideo_UpdateReceiving, STUB, Success, NO, 0),
    E(RTCVideo_UpdateSending, STUB, Success, NO, 0),
    E(RTC_AddNotifyDisconnected, NOTIFY, Success, NO, 0),
    E(RTC_AddNotifyParticipantStatusChanged, NOTIFY, Success, NO, 0),
    E(RTC_AddNotifyRoomStatisticsUpdated, NOTIFY, Success, NO, 0),
    E(RTC_BlockParticipant, ASYNC, NoConnection, NO, 0),
    E(RTC_GetAudioInterface, ZERO, Success, NO, 0),
    E(RTC_GetDataInterface, ZERO, Success, NO, 0),
    E(RTC_JoinRoom, ASYNC, NoConnection, NO, 0),
    E(RTC_LeaveRoom, ASYNC, NoConnection, NO, 0),
    E(RTC_RemoveNotifyDisconnected, ZERO, Success, NO, 0),
    E(RTC_RemoveNotifyParticipantStatusChanged, ZERO, Success, NO, 0),
    E(RTC_RemoveNotifyRoomStatisticsUpdated, ZERO, Success, NO, 0),
    E(RTC_SetRoomSetting, RESULT, Success, NO, 0),
    E(RTC_SetSetting, RESULT, Success, NO, 0),
    E(Reports_SendPlayerBehaviorReport, ASYNC, NoConnection, NO, 0),
    E(Sanctions_CopyPlayerSanctionByIndex, RESULT, NotFound, 2, 0),
    E(Sanctions_CreatePlayerSanctionAppeal, ASYNC, NoConnection, NO, 0),
    E(Sanctions_GetPlayerSanctionCount, ZERO, Success, NO, 0),
    E(Sanctions_PlayerSanction_Release, RELEASE, Success, NO, 0),
    E(Sanctions_QueryActivePlayerSanctions, ASYNC, NoConnection, NO, 0),
    E(SessionDetails_Attribute_Release, RELEASE, Success, NO, 0),
    E(SessionDetails_CopyInfo, RESULT, NotFound, 2, 0),
    E(SessionDetails_CopySessionAttributeByIndex, RESULT, NotFound, 2, 0),
    E(SessionDetails_CopySessionAttributeByKey, RESULT, NotFound, 2, 0),
    E(SessionDetails_GetSessionAttributeCount, ZERO, Success, NO, 0),
    E(SessionDetails_Info_Release, RELEASE, Success, NO, 0),
    E(SessionDetails_Release, RELEASE, Success, NO, 0),
    E(SessionModification_AddAttribute, RESULT, Success, NO, 0),
    E(SessionModification_Release, RELEASE, Success, NO, 0),
    E(SessionModification_RemoveAttribute, RESULT, Success, NO, 0),
    E(SessionModification_SetAllowedPlatformIds, RESULT, Success, NO, 0),
    E(SessionModification_SetBucketId, RESULT, Success, NO, 0),
    E(SessionModification_SetHostAddress, RESULT, Success, NO, 0),
    E(SessionModification_SetInvitesAllowed, RESULT, Success, NO, 0),
    E(SessionModification_SetJoinInProgressAllowed, RESULT, Success, NO, 0),
    E(SessionModification_SetMaxPlayers, RESULT, Success, NO, 0),
    E(SessionModification_SetPermissionLevel, RESULT, Success, NO, 0),
    E(SessionSearch_CopySearchResultByIndex, RESULT, NotFound, 2, 0),
    E(SessionSearch_Find, ASYNC, NoConnection, NO, 0),
    E(SessionSearch_GetSearchResultCount, ZERO, Success, NO, 0),
    E(SessionSearch_Release, RELEASE, Success, NO, 0),
    E(SessionSearch_RemoveParameter, RESULT, Success, NO, 0),
    E(SessionSearch_SetMaxResults, RESULT, Success, NO, 0),
    E(SessionSearch_SetParameter, RESULT, Success, NO, 0),
    E(SessionSearch_SetSessionId, RESULT, Success, NO, 0),
    E(SessionSearch_SetTargetUserId, RESULT, Success, NO, 0),
    E(Sessions_AddNotifyJoinSessionAccepted, NOTIFY, Success, NO, 0),
    E(Sessions_AddNotifyLeaveSessionRequested, NOTIFY, Success, NO, 0),
    E(Sessions_AddNotifySendSessionNativeInviteRequested, NOTIFY, Success, NO, 0),
    E(Sessions_AddNotifySessionInviteAccepted, NOTIFY, Success, NO, 0),
    E(Sessions_AddNotifySessionInviteReceived, NOTIFY, Success, NO, 0),
    E(Sessions_AddNotifySessionInviteRejected, NOTIFY, Success, NO, 0),
    E(Sessions_CopyActiveSessionHandle, RESULT, NotFound, 2, 0),
    E(Sessions_CopySessionHandleByInviteId, RESULT, NotFound, 2, 0),
    E(Sessions_CopySessionHandleByUiEventId, RESULT, NotFound, 2, 0),
    E(Sessions_CopySessionHandleForPresence, RESULT, NotFound, 2, 0),
    E(Sessions_CreateSessionModification, CREATE, Success, 2, 0),
    E(Sessions_CreateSessionSearch, CREATE, Success, 2, 0),
    E(Sessions_DestroySession, ASYNC, NoConnection, NO, 0),
    E(Sessions_DumpSessionState, RESULT, Success, NO, 0),
    E(Sessions_EndSession, ASYNC, NoConnection, NO, 0),
    E(Sessions_GetInviteCount, ZERO, Success, NO, 0),
    E(Sessions_GetInviteIdByIndex, RESULT, NotFound, NO, 0),
    E(Sessions_IsUserInSession, RESULT, NotFound, NO, 0),
    E(Sessions_JoinSession, ASYNC, NoConnection, NO, 0),
    E(Sessions_QueryInvites, ASYNC, NoConnection, NO, 0),
    E(Sessions_RegisterPlayers, ASYNC, NoConnection, NO, 0),
    E(Sessions_RejectInvite, ASYNC, NoConnection, NO, 0),
    E(Sessions_RemoveNotifyJoinSessionAccepted, ZERO, Success, NO, 0),
    E(Sessions_RemoveNotifyLeaveSessionRequested, ZERO, Success, NO, 0),
    E(Sessions_RemoveNotifySendSessionNativeInviteRequested, ZERO, Success, NO, 0),
    E(Sessions_RemoveNotifySessionInviteAccepted, ZERO, Success, NO, 0),
    E(Sessions_RemoveNotifySessionInviteReceived, ZERO, Success, NO, 0),
    E(Sessions_RemoveNotifySessionInviteRejected, ZERO, Success, NO, 0),
    E(Sessions_SendInvite, ASYNC, NoConnection, NO, 0),
    E(Sessions_StartSession, ASYNC, NoConnection, NO, 0),
    E(Sessions_UnregisterPlayers, ASYNC, NoConnection, NO, 0),
    E(Sessions_UpdateSession, ASYNC, NoConnection, NO, 0),
    E(Sessions_UpdateSessionModification, RESULT, NotFound, 2, 0),
    E(Shutdown, SPECIAL, Success, NO, 0),
    E(Stats_CopyStatByIndex, RESULT, NotFound, 2, 0),
    E(Stats_CopyStatByName, RESULT, NotFound, 2, 0),
    E(Stats_GetStatsCount, ZERO, Success, NO, 0),
    E(Stats_IngestStat, ASYNC, NoConnection, NO, 0),
    E(Stats_QueryStats, ASYNC, NoConnection, NO, 0),
    E(Stats_Stat_Release, RELEASE, Success, NO, 0),
    E(TitleStorageFileTransferRequest_CancelRequest, RESULT, Success, NO, 0),
    E(TitleStorageFileTransferRequest_GetFileRequestState, RESULT, NoConnection, NO, 0),
    E(TitleStorageFileTransferRequest_GetFilename, RESULT, NotFound, 3, EF_O4),
    E(TitleStorageFileTransferRequest_Release, RELEASE, Success, NO, 0),
    E(TitleStorage_CopyFileMetadataAtIndex, RESULT, NotFound, 2, 0),
    E(TitleStorage_CopyFileMetadataByFilename, RESULT, NotFound, 2, 0),
    E(TitleStorage_DeleteCache, ASYNC, Success, NO, EF_RETOK),
    E(TitleStorage_FileMetadata_Release, RELEASE, Success, NO, 0),
    E(TitleStorage_GetFileMetadataCount, ZERO, Success, NO, 0),
    E(TitleStorage_QueryFile, ASYNC, NoConnection, NO, 0),
    E(TitleStorage_QueryFileList, ASYNC, NoConnection, NO, 0),
    E(TitleStorage_ReadFile, ASYNC, NoConnection, NO, EF_RETOBJ),
    E(UI_AcknowledgeEventId, RESULT, Success, NO, 0),
    E(UI_AddNotifyDisplaySettingsUpdated, NOTIFY, Success, NO, 0),
    E(UI_AddNotifyMemoryMonitor, NOTIFY, Success, NO, 0),
    E(UI_GetFriendsExclusiveInput, ZERO, Success, NO, 0),
    E(UI_GetFriendsVisible, ZERO, Success, NO, 0),
    E(UI_GetNotificationLocationPreference, ZERO, Success, NO, 0),
    E(UI_GetToggleFriendsButton, ZERO, Success, NO, 0),
    E(UI_GetToggleFriendsKey, ZERO, Success, NO, 0),
    E(UI_HideFriends, ASYNC, NoConnection, NO, 0),
    E(UI_IsSocialOverlayPaused, ZERO, Success, NO, 0),
    E(UI_IsValidButtonCombination, ZERO, Success, NO, 0),
    E(UI_IsValidKeyCombination, ZERO, Success, NO, 0),
    E(UI_PauseSocialOverlay, RESULT, Success, NO, 0),
    E(UI_PrePresent, RESULT, Success, NO, 0),
    E(UI_RemoveNotifyDisplaySettingsUpdated, ZERO, Success, NO, 0),
    E(UI_RemoveNotifyMemoryMonitor, ZERO, Success, NO, 0),
    E(UI_ReportInputState, RESULT, Success, NO, 0),
    E(UI_SetDisplayPreference, RESULT, Success, NO, 0),
    E(UI_SetToggleFriendsButton, RESULT, Success, NO, 0),
    E(UI_SetToggleFriendsKey, RESULT, Success, NO, 0),
    E(UI_ShowBlockPlayer, ASYNC, NoConnection, NO, 0),
    E(UI_ShowFriends, ASYNC, NoConnection, NO, 0),
    E(UI_ShowNativeProfile, ASYNC, NoConnection, NO, 0),
    E(UI_ShowReportPlayer, ASYNC, NoConnection, NO, 0),
    E(UserInfo_BestDisplayName_Release, RELEASE, Success, NO, 0),
    E(UserInfo_CopyBestDisplayName, RESULT, NotFound, 2, 0),
    E(UserInfo_CopyBestDisplayNameWithPlatform, RESULT, NotFound, 2, 0),
    E(UserInfo_CopyExternalUserInfoByAccountId, RESULT, NotFound, 2, 0),
    E(UserInfo_CopyExternalUserInfoByAccountType, RESULT, NotFound, 2, 0),
    E(UserInfo_CopyExternalUserInfoByIndex, RESULT, NotFound, 2, 0),
    E(UserInfo_CopyUserInfo, RESULT, NotFound, 2, 0),
    E(UserInfo_ExternalUserInfo_Release, RELEASE, Success, NO, 0),
    E(UserInfo_GetExternalUserInfoCount, ZERO, Success, NO, 0),
    E(UserInfo_GetLocalPlatformType, ZERO, Success, NO, 0),
    E(UserInfo_QueryUserInfo, ASYNC, NoConnection, NO, 0),
    E(UserInfo_QueryUserInfoByDisplayName, ASYNC, NoConnection, NO, 0),
    E(UserInfo_QueryUserInfoByExternalAccount, ASYNC, NoConnection, NO, 0),
    E(UserInfo_Release, RELEASE, Success, NO, 0),
};
#undef E
#undef NO
#define EOS_NEXPORTS (sizeof eos_exports / sizeof *eos_exports)
#endif

#define EOS_MAX_PLATFORM 4
#define EOS_MAX_OBJ 256      // live local objects (searches, modifications, file transfers)
#define EOS_NSLOT 64         // interface handles per platform: the Platform_* rows' places
#define EOS_INFO_SIZE 256    // a callback info: the largest of the SDK's is 13 fields
typedef struct { uint64_t fn, cd; int32_t res; uint8_t cdoff; int8_t plat; const char *name; } eos_op;   // a queued completion; plat: the platform whose Tick calls it (-1: any)
typedef struct {
    int initialized, shutdown;
    uint64_t next_notify;
    unsigned queued, delivered, dropped;   // completions, for the log and the test
    unsigned exhausted;                    // Create* / file transfers refused because every local object is in use (hle_eos.c logs the first)
    eos_op *q; unsigned nq, cap;
    uint8_t live[EOS_MAX_PLATFORM], used[EOS_MAX_OBJ], obj_plat[EOS_MAX_OBJ];   // obj_plat: the platform a local object was made through, plus 1 (0: none known)
    _Alignas(16) uint8_t platform[EOS_MAX_PLATFORM][16];             // the handles: addresses the game only passes back, never read through
    _Alignas(16) uint8_t ifs[EOS_MAX_PLATFORM][EOS_NSLOT][16];
    _Alignas(16) uint8_t obj[EOS_MAX_OBJ][16];
} eos_state;
typedef struct { uint64_t value; const char *what; eos_op *run; unsigned nrun; } eos_answer;   // run: the completions a Tick took, for eos_standin_deliver (outside the lock)

static inline int eos_is_name(const char *name) { return name && !strncmp(name, "EOS_", 4); }

static inline const char *eos_result_name(uint64_t r) {   // every result the stand-in gives
    switch ((uint32_t)r) {
        case EOS_R_Success: return "EOS_Success";
        case EOS_R_NoConnection: return "EOS_NoConnection";
        case EOS_R_InvalidUser: return "EOS_InvalidUser";
        case EOS_R_InvalidParameters: return "EOS_InvalidParameters";
        case EOS_R_NotConfigured: return "EOS_NotConfigured";
        case EOS_R_AlreadyConfigured: return "EOS_AlreadyConfigured";
        case EOS_R_NotFound: return "EOS_NotFound";
        case EOS_R_OperationWillRetry: return "EOS_OperationWillRetry";
        case EOS_R_NoChange: return "EOS_NoChange";
        case EOS_R_LimitExceeded: return "EOS_LimitExceeded";
        default: return "EOS_UnexpectedError";
    }
}

static inline int eos_starts(const char *s, const char *p) { return !strncmp(s, p, strlen(p)); }
static inline int eos_ends(const char *s, const char *p) { size_t n = strlen(s), k = strlen(p); return n >= k && !strcmp(s + n - k, p); }

static inline const eos_export *eos_export_find(const char *name) {
    size_t lo = 0, hi = EOS_NEXPORTS;
    while (lo < hi) {
        size_t mid = (lo + hi) / 2; int c = strcmp(name, eos_exports[mid].name);
        if (!c) return &eos_exports[mid];
        if (c < 0) hi = mid; else lo = mid + 1;
    }
    return NULL;
}

// A name the table does not have (an SDK version with other exports): its family by the name's pattern, with no output to clear and no async family (its delegate's place is unknown)
static inline eos_export eos_guess(const char *name) {
    eos_export e = {name, EK_STUB, EOS_R_Success, 0xff, 0};
    const char *call = strchr(name + 4, '_');
    if (eos_starts(name, "EOS_Platform_Get") && eos_ends(name, "Interface")) e.kind = EK_GETIF;
    else if (eos_starts(name, "EOS_Platform_Get") && eos_ends(name, "Code")) e.kind = EK_RESULT, e.res = EOS_R_NotFound;
    else if (call && eos_starts(call + 1, "AddNotify")) e.kind = EK_NOTIFY;
    else if (call && eos_starts(call + 1, "RemoveNotify")) e.kind = EK_ZERO;
    else if (eos_ends(name, "_Release")) e.kind = EK_RELEASE;
    else if (call && eos_starts(call + 1, "Copy")) e.kind = EK_RESULT, e.res = EOS_R_NotFound;
    return e;
}

static inline int eos_platform_of(const eos_state *st, uint64_t h) {
    for (int p = 0; p < EOS_MAX_PLATFORM; p++) if (st->live[p] && h == (uint64_t)(uintptr_t)st->platform[p]) return p;
    return -1;
}
// The platform a handle belongs to: a platform, one of its interfaces (live or not), or a local object made through one; -1 for any other handle (null, foreign)
static inline int eos_platform_owning(const eos_state *st, uint64_t h) {
    int p = eos_platform_of(st, h);
    if (p >= 0) return p;
    uint64_t lo = (uint64_t)(uintptr_t)st->ifs[0];
    if (h >= lo && h < lo + sizeof st->ifs) return (int)((h - lo) / sizeof st->ifs[0]);
    lo = (uint64_t)(uintptr_t)st->obj[0];
    if (h >= lo && h < lo + sizeof st->obj) { unsigned i = (unsigned)((h - lo) / sizeof st->obj[0]); return st->used[i] ? st->obj_plat[i] - 1 : -1; }
    return -1;
}
static inline uint64_t eos_obj_new(eos_state *st, int plat) {   // 0 when all EOS_MAX_OBJ are in use (counted in exhausted)
    for (int i = 0; i < EOS_MAX_OBJ; i++) if (!st->used[i]) { st->used[i] = 1; st->obj_plat[i] = (uint8_t)(plat + 1); return (uint64_t)(uintptr_t)st->obj[i]; }
    st->exhausted++;
    return 0;
}
static inline int eos_obj_free(eos_state *st, uint64_t h) {   // 0 for a handle that is not a live object of the stand-in (null, freed already, or the SDK's own struct)
    uint64_t lo = (uint64_t)(uintptr_t)st->obj[0], hi = lo + sizeof st->obj;
    if (h < lo || h >= hi || (h - lo) % sizeof st->obj[0]) return 0;
    unsigned i = (unsigned)((h - lo) / sizeof st->obj[0]);
    if (!st->used[i]) return 0;
    st->used[i] = 0; return 1;
}
static inline int eos_queue(eos_state *st, uint64_t fn, uint64_t cd, int32_t res, uint8_t cdoff, int plat, const char *name) {
    if (plat >= 0 && !st->live[plat]) { st->dropped++; return 1; }   // an interface of a released platform: the SDK calls nothing for it
    if (st->nq == st->cap) {
        unsigned cap = st->cap ? st->cap * 2 : 32; eos_op *q = realloc(st->q, cap * sizeof *q);
        if (!q) return 0;
        st->q = q; st->cap = cap;
    }
    st->q[st->nq++] = (eos_op){fn, cd, res, cdoff, (int8_t)plat, name}; st->queued++;
    return 1;
}
// Drop the queued completions of platform p (p < 0: all of them), none called
static inline void eos_drop(eos_state *st, int p) {
    unsigned keep = 0;
    for (unsigned i = 0; i < st->nq; i++) if (p >= 0 && st->q[i].plat != p) st->q[keep++] = st->q[i];
    st->dropped += st->nq - keep; st->nq = keep;
}

// The answer to one call of `name` with the guest's argument registers x0-x7 (args). An output pointer the caller gives is written (cleared, or a new handle)
static inline eos_answer eos_standin_answer(const char *name, const uint64_t *args, eos_state *st) {
    const eos_export *row = eos_export_find(name); eos_export guess;
    if (!row) { guess = eos_guess(name); row = &guess; }
    switch (row->kind) {
    case EK_SPECIAL:
        if (!strcmp(name, "EOS_Initialize")) {   // no network needed; a second call is EOS_AlreadyConfigured, as in the SDK
            if (st->initialized) return (eos_answer){EOS_R_AlreadyConfigured, "EOS_AlreadyConfigured (initialized already)", NULL, 0};
            st->initialized = 1; return (eos_answer){EOS_R_Success, "EOS_Success (initialized offline)", NULL, 0};
        }
        if (!strcmp(name, "EOS_Shutdown")) {
            if (!st->initialized || st->shutdown) return (eos_answer){EOS_R_NotConfigured, "EOS_NotConfigured (not initialized)", NULL, 0};
            st->shutdown = 1; eos_drop(st, -1);   // nothing is called back after the SDK shut down
            return (eos_answer){EOS_R_Success, "EOS_Success", NULL, 0};
        }
        if (!strcmp(name, "EOS_Platform_Create")) {   // the SDK gives no platform before EOS_Initialize, after EOS_Shutdown or without options
            if (!st->initialized || st->shutdown || !args[0]) return (eos_answer){0, "null (not initialized, or no options)", NULL, 0};
            for (int p = 0; p < EOS_MAX_PLATFORM; p++)
                if (!st->live[p]) { st->live[p] = 1; return (eos_answer){(uint64_t)(uintptr_t)st->platform[p], "a platform handle, offline", NULL, 0}; }
            return (eos_answer){0, "null (no platform free)", NULL, 0};
        }
        if (!strcmp(name, "EOS_Platform_Release")) {   // the platform's queued completions go with it: the SDK calls nothing after the release
            int p = eos_platform_of(st, args[0]);
            if (p < 0) return (eos_answer){0, "nothing to release", NULL, 0};
            st->live[p] = 0;
            int any = 0; for (int i = 0; i < EOS_MAX_PLATFORM; i++) any |= st->live[i];
            eos_drop(st, any ? p : -1);   // the last platform takes those of no platform (a null handle's) with it
            return (eos_answer){0, "the platform released", NULL, 0};
        }
        if (!strcmp(name, "EOS_Platform_Tick")) {   // this platform's completions queued before this Tick (and those of no platform), one call each; those they queue wait for the next
            int p = eos_platform_of(st, args[0]);
            if (p < 0 || !st->nq) return (eos_answer){0, "nothing to complete", NULL, 0};
            eos_op *run = malloc(st->nq * sizeof *run);
            if (!run) return (eos_answer){0, "the completions could not be taken (no memory): left for the next Tick", NULL, 0};
            unsigned nrun = 0, keep = 0;
            for (unsigned i = 0; i < st->nq; i++) if (st->q[i].plat == p || st->q[i].plat < 0) run[nrun++] = st->q[i]; else st->q[keep++] = st->q[i];
            st->nq = keep; st->delivered += nrun;
            if (!nrun) { free(run); return (eos_answer){0, "nothing to complete", NULL, 0}; }
            return (eos_answer){0, "completions called", run, nrun};
        }
        if (!strcmp(name, "EOS_Platform_GetNetworkStatus")) return (eos_answer){EOS_NS_Offline, "EOS_NS_Offline", NULL, 0};
        if (!strcmp(name, "EOS_Platform_GetApplicationStatus")) return (eos_answer){EOS_AS_Foreground, "EOS_AS_Foreground", NULL, 0};
        if (!strcmp(name, "EOS_EResult_ToString")) return (eos_answer){(uint64_t)(uintptr_t)eos_result_name(args[0]), "the result's name", NULL, 0};
        if (!strcmp(name, "EOS_EResult_IsOperationComplete")) return (eos_answer){(uint32_t)args[0] != EOS_R_OperationWillRetry, "true unless EOS_OperationWillRetry", NULL, 0};
        if (!strcmp(name, "EOS_ENetworkStatus_ToString")) {
            static const char *ns[] = {"EOS_NS_Disabled", "EOS_NS_Offline", "EOS_NS_Online"};
            return (eos_answer){(uint32_t)args[0] < 3 ? (uint64_t)(uintptr_t)ns[(uint32_t)args[0]] : 0, "the status's name", NULL, 0};
        }
        if (!strcmp(name, "EOS_EApplicationStatus_ToString")) {
            static const char *as[] = {"EOS_AS_BackgroundConstrained", "EOS_AS_BackgroundUnconstrained", "EOS_AS_BackgroundSuspended", "EOS_AS_Foreground"};
            return (eos_answer){(uint32_t)args[0] < 4 ? (uint64_t)(uintptr_t)as[(uint32_t)args[0]] : 0, "the status's name", NULL, 0};
        }
        if (!strcmp(name, "EOS_GetVersion")) return (eos_answer){(uint64_t)(uintptr_t)"1.17.0", "the SDK version", NULL, 0};
        return (eos_answer){0, "0", NULL, 0};
    case EK_GETIF: {   // one handle per interface and platform: the row's place among the Platform_* rows
        int p = eos_platform_of(st, args[0]);
        if (p < 0) return (eos_answer){0, "null (not a live platform)", NULL, 0};
        const eos_export *first = eos_export_find("EOS_Platform_CheckForLauncherAndRestart");   // the first Platform_* row
        size_t slot = row >= eos_exports && row < eos_exports + EOS_NEXPORTS && first && row >= first ? (size_t)(row - first) : EOS_NSLOT - 1;
        if (slot >= EOS_NSLOT) slot = EOS_NSLOT - 1;
        return (eos_answer){(uint64_t)(uintptr_t)st->ifs[p][slot], "an interface handle, offline", NULL, 0};
    }
    case EK_ZERO: return (eos_answer){0, "0 (none offline: no count, no handle, not logged in)", NULL, 0};
    case EK_RELEASE: return (eos_answer){0, eos_obj_free(st, args[0]) ? "freed" : "nothing of the stand-in's to free", NULL, 0};
    case EK_RESULT:
        if (row->res != EOS_R_Success && row->out < 8 && args[row->out]) {
            if (row->flags & EF_O4) memset((void *)(uintptr_t)args[row->out], 0, 4); else memset((void *)(uintptr_t)args[row->out], 0, 8);
        }
        return (eos_answer){row->res, eos_result_name(row->res), NULL, 0};
    case EK_CREATE: {   // a local object: a search or a modification the game fills, then hands to an async call that completes offline
        uint64_t *out = row->out < 8 ? (uint64_t *)(uintptr_t)args[row->out] : NULL;
        if (!out) return (eos_answer){EOS_R_InvalidParameters, "EOS_InvalidParameters (no output)", NULL, 0};
        if (!(*out = eos_obj_new(st, eos_platform_owning(st, args[0])))) return (eos_answer){EOS_R_LimitExceeded, "EOS_LimitExceeded (no object free)", NULL, 0};
        return (eos_answer){EOS_R_Success, "EOS_Success (a local object)", NULL, 0};
    }
    case EK_ASYNC: {
        uint64_t fn = args[3]; int plat = eos_platform_owning(st, args[0]);
        int32_t res = !args[0] || !args[1] ? EOS_R_InvalidParameters : row->res;
        uint64_t ret = row->flags & EF_RETOBJ ? (res == EOS_R_InvalidParameters ? 0 : eos_obj_new(st, plat)) : row->flags & EF_RETOK ? (uint64_t)res : 0;
        if (!fn) return (eos_answer){ret, "no completion delegate: nothing queued", NULL, 0};
        if (!eos_queue(st, fn, args[2], res, row->flags & EF_CD16 ? 16 : 8, plat, row->name)) return (eos_answer){ret, "the queue could not grow", NULL, 0};
        return (eos_answer){ret, res == EOS_R_NoConnection ? "queued: EOS_NoConnection on the next Tick" : res == EOS_R_Success ? "queued: EOS_Success on the next Tick" : "queued: EOS_InvalidParameters on the next Tick", NULL, 0};
    }
    case EK_NOTIFY:
        if (!args[0] || !args[3]) return (eos_answer){0, "EOS_INVALID_NOTIFICATIONID (no handle or no function)", NULL, 0};
        return (eos_answer){++st->next_notify, "a notification ID (nothing notifies offline)", NULL, 0};
    default: return (eos_answer){0, "0, as the unimplemented stub (no public declaration)", NULL, 0};
    }
}

// The completions a Tick took (eos_answer.run), outside any lock: each delegate is called with its info, then the list is freed
static inline void eos_standin_deliver(eos_op *run, unsigned n) {
    for (unsigned i = 0; i < n; i++) {
        _Alignas(16) uint8_t info[EOS_INFO_SIZE];
        memset(info, 0, sizeof info);
        memcpy(info, &run[i].res, sizeof run[i].res);
        memcpy(info + run[i].cdoff, &run[i].cd, sizeof run[i].cd);
        ((void (*)(const void *))(uintptr_t)run[i].fn)(info);
    }
    free(run);
}

void old_log(const char *fmt, ...);
int eos_sdk_in_modules(void);
#define LOG(...) old_log(__VA_ARGS__)
#define pn_env_get getenv
static pthread_mutex_t g_eos_mu = PTHREAD_MUTEX_INITIALIZER;
static eos_state g_eos;

int eos_standin_on(void) {
    static int env = -2, logged;
    if (env == -2) { const char *e = pn_env_get("DM_EOS_STANDIN"); env = e && *e ? atoi(e) == 1 : -1; }
    int on = env >= 0 ? env : eos_sdk_in_modules();
    if (!logged) {
        logged = 1;
        if (env >= 0) LOG("EOS stand-in %s (DM_EOS_STANDIN=%d)%s", on ? "on" : "off", env, on ? ": EOS_* calls get offline answers" : ": an EOS SDK the game ships is refused, as before");
        else if (on) LOG("EOS stand-in on: the game's modules include the Epic Online Services SDK, its EOS_* calls get offline answers (DM_EOS_STANDIN=0 refuses the SDK instead)");
    }
    return on;
}

uint64_t eos_standin_call(const char *name, const uint64_t *regs, int first) {
    pthread_mutex_lock(&g_eos_mu);
    unsigned full = g_eos.exhausted;
    eos_answer a = eos_standin_answer(name, regs, &g_eos);
    full = !full && g_eos.exhausted;   // the first refusal for want of a local object
    pthread_mutex_unlock(&g_eos_mu);
    if (first) LOG("EOS stand-in: %s → %#llx, %s", name, (unsigned long long)a.value, a.what);
    if (full) LOG("[RED] EOS stand-in: %s: all %d local objects (searches, modifications, file transfers) are in use, the game released none of them; refused (first case)", name, EOS_MAX_OBJ);
    if (a.nrun) {   // the delegates are the game's code: called outside the lock, since they may call the SDK again
        static int shown;
        for (unsigned i = 0; i < a.nrun && shown < 16; i++, shown++)
            LOG("EOS stand-in: %s calls %s's completion with %s", name, a.run[i].name, eos_result_name((uint32_t)a.run[i].res));
        eos_standin_deliver(a.run, a.nrun);
    }
    return a.value;
}
#endif
