#include <winscard.h>

extern __typeof__(SCardEstablishContext) b25_proxy_establish_context;
extern __typeof__(SCardReleaseContext) b25_proxy_release_context;
extern __typeof__(SCardListReaders) b25_proxy_list_readers;
extern __typeof__(SCardConnect) b25_proxy_connect;
extern __typeof__(SCardDisconnect) b25_proxy_disconnect;
extern __typeof__(SCardTransmit) b25_proxy_transmit;

#define SCardEstablishContext b25_proxy_establish_context
#define SCardReleaseContext b25_proxy_release_context
#define SCardListReaders b25_proxy_list_readers
#define SCardConnect b25_proxy_connect
#define SCardDisconnect b25_proxy_disconnect
#define SCardTransmit b25_proxy_transmit
/* A failed B-CAS probe must not reset an A-CAS used by other proxy clients. */
#undef SCARD_RESET_CARD
#define SCARD_RESET_CARD SCARD_LEAVE_CARD
#define create_b_cas_card create_proxy_b_cas_card
#define override_card_reader_name_pattern override_proxy_card_reader_name_pattern
#include "../externals/libaribb25/aribb25/b_cas_card.c"
