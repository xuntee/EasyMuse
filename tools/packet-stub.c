/* Minimal packet.dll compatibility stub (EasyMuse, MIT).
 *
 * Official easytier-core.exe / easytier-cli.exe (v2.7.2, full build)
 * statically import packet.dll via pnet_datalink's winpcap backend.
 * On machines without Npcap/WinPcap installed, Windows shows a modal
 * "packet.dll not found" system-error dialog and the process never
 * starts -- EasyMuse's device page querying peers then appears hung.
 *
 * EasyMuse releases this stub next to core/cli ONLY when no real
 * packet.dll exists in System32 / System32\Npcap, so a real Npcap
 * install is never shadowed. The stub reports an empty adapter list
 * and fails adapter opens gracefully: pnet raw-packet features are
 * unavailable (same as no Npcap), while TUN mesh + RPC peer query,
 * which do not need raw capture, work normally.
 *
 * Build (llvm-mingw):
 *   x86_64-w64-mingw32-clang -shared -O2 -s -nostdlib -Wl,-e,DllMain \
 *       -o assets/packet.dll tools/packet-stub.c
 * Then: python3 tools/pack-assets.py  (update ET_PACKET_RAW_LEN)
 */
#include <windows.h>

BOOL WINAPI DllMain(HINSTANCE h, DWORD reason, LPVOID reserved) {
    (void)h; (void)reason; (void)reserved;
    return TRUE;
}

/* Report an empty, double-NUL-terminated adapter name list. */
__declspec(dllexport) BOOL PacketGetAdapterNames(PCHAR names, PULONG length) {
    if (length == NULL) return FALSE;
    if (names == NULL || *length < 2) { *length = 2; return FALSE; }
    names[0] = '\0';
    names[1] = '\0';
    *length = 2;
    return TRUE;
}

__declspec(dllexport) LPVOID PacketOpenAdapter(PCHAR name) {
    (void)name;
    return NULL; /* no raw-capture adapter available */
}

__declspec(dllexport) VOID PacketCloseAdapter(LPVOID adapter) { (void)adapter; }

__declspec(dllexport) LPVOID PacketAllocatePacket(VOID) { return NULL; }

__declspec(dllexport) VOID PacketInitPacket(LPVOID packet, LPVOID buffer, UINT length) {
    (void)packet; (void)buffer; (void)length;
}

__declspec(dllexport) VOID PacketFreePacket(LPVOID packet) { (void)packet; }

__declspec(dllexport) BOOL PacketSendPacket(LPVOID adapter, LPVOID packet, BOOL sync) {
    (void)adapter; (void)packet; (void)sync;
    return FALSE;
}

__declspec(dllexport) BOOL PacketReceivePacket(LPVOID adapter, LPVOID packet, BOOL sync) {
    (void)adapter; (void)packet; (void)sync;
    return FALSE;
}

__declspec(dllexport) BOOL PacketSetBuff(LPVOID adapter, INT size) {
    (void)adapter; (void)size;
    return FALSE;
}

__declspec(dllexport) BOOL PacketSetMinToCopy(LPVOID adapter, INT size) {
    (void)adapter; (void)size;
    return FALSE;
}

__declspec(dllexport) BOOL PacketSetHwFilter(LPVOID adapter, ULONG filter) {
    (void)adapter; (void)filter;
    return FALSE;
}
