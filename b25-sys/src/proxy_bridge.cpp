#include <memory>
#include <mutex>
#include <unordered_map>
#include "proxy/client.h"

struct ProxyContext {
    std::shared_ptr<CasProxyClient> client;
    SCARDCONTEXT remote;
};
struct ProxyCard {
    std::shared_ptr<CasProxyClient> client;
    SCARDHANDLE remote;
};
static thread_local std::string proxy_host;
static thread_local uint16_t proxy_port;
static std::mutex proxy_mutex;
static uintptr_t next_handle = 1;
static std::unordered_map<SCARDCONTEXT, ProxyContext> contexts;
static std::unordered_map<SCARDHANDLE, ProxyCard> cards;

extern "C" {
int b25_proxy_set_endpoint(const char *endpoint) {
    auto address = casproxy::parseAddress(endpoint);
    if (!address) return -1;
    proxy_host = address->first;
    proxy_port = address->second;
    return 0;
}

LONG b25_proxy_establish_context(DWORD scope, LPCVOID reserved1, LPCVOID reserved2, LPSCARDCONTEXT context) {
    try {
        auto client = std::make_shared<CasProxyClient>(proxy_host, proxy_port);
        SCARDCONTEXT remote = 0;
        LONG status = client->scardEstablishContext(scope, reserved1, reserved2, &remote);
        if (status != SCARD_S_SUCCESS) return status;
        std::lock_guard<std::mutex> lock(proxy_mutex);
        *context = static_cast<SCARDCONTEXT>(next_handle++);
        contexts.emplace(*context, ProxyContext{client, remote});
        return status;
    }
    catch (...) { return SCARD_F_INTERNAL_ERROR; }
}
LONG b25_proxy_release_context(SCARDCONTEXT context) {
    try {
        ProxyContext entry;
        {
            std::lock_guard<std::mutex> lock(proxy_mutex);
            entry = contexts.at(context);
            contexts.erase(context);
        }
        return entry.client->scardReleaseContext(entry.remote);
    }
    catch (...) { return SCARD_F_INTERNAL_ERROR; }
}
LONG b25_proxy_list_readers(SCARDCONTEXT context, LPCSTR groups, LPSTR readers, LPDWORD length) {
    try {
        ProxyContext entry;
        { std::lock_guard<std::mutex> lock(proxy_mutex); entry = contexts.at(context); }
        return entry.client->scardListReaders(entry.remote, groups, readers, length);
    }
    catch (...) { return SCARD_F_INTERNAL_ERROR; }
}
LONG b25_proxy_connect(SCARDCONTEXT context, LPCSTR reader, DWORD share, DWORD protocols, LPSCARDHANDLE card, LPDWORD active) {
    try {
        ProxyContext entry;
        { std::lock_guard<std::mutex> lock(proxy_mutex); entry = contexts.at(context); }
        SCARDHANDLE remote = 0;
        LONG status = entry.client->scardConnect(entry.remote, reader, share, protocols, &remote, active);
        if (status != SCARD_S_SUCCESS) return status;
        std::lock_guard<std::mutex> lock(proxy_mutex);
        *card = static_cast<SCARDHANDLE>(next_handle++);
        cards.emplace(*card, ProxyCard{entry.client, remote});
        return status;
    }
    catch (...) { return SCARD_F_INTERNAL_ERROR; }
}
LONG b25_proxy_disconnect(SCARDHANDLE card, DWORD disposition) {
    try {
        ProxyCard entry;
        {
            std::lock_guard<std::mutex> lock(proxy_mutex);
            entry = cards.at(card);
            cards.erase(card);
        }
        return entry.client->scardDisconnect(entry.remote, disposition);
    }
    catch (...) { return SCARD_F_INTERNAL_ERROR; }
}
LONG b25_proxy_transmit(SCARDHANDLE card, LPCSCARD_IO_REQUEST send_pci, LPCBYTE send, DWORD send_len, LPSCARD_IO_REQUEST recv_pci, LPBYTE recv, LPDWORD recv_len) {
    try {
        ProxyCard entry;
        { std::lock_guard<std::mutex> lock(proxy_mutex); entry = cards.at(card); }
        return entry.client->scardTransmit(entry.remote, send_pci, send, send_len, recv_pci, recv, recv_len);
    }
    catch (...) { return SCARD_F_INTERNAL_ERROR; }
}
}
