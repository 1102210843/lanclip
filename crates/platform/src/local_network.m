#import <Foundation/Foundation.h>
#import <Network/Network.h>
#import <stdatomic.h>

// 0 = requesting/unknown, 1 = allowed, 2 = denied or network unavailable.
static dispatch_queue_t lanclip_permission_queue = NULL;
static nw_browser_t lanclip_permission_browser = nil;
static _Atomic int lanclip_permission_state = 0;

void lanclip_request_local_network_permission(void) {
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        lanclip_permission_queue = dispatch_queue_create("io.lanclip.local-network-permission", DISPATCH_QUEUE_SERIAL);
    });
    dispatch_async(lanclip_permission_queue, ^{
        if (lanclip_permission_browser != nil) {
            nw_browser_cancel(lanclip_permission_browser);
            lanclip_permission_browser = nil;
        }
        atomic_store(&lanclip_permission_state, 0);
        nw_browse_descriptor_t descriptor = nw_browse_descriptor_create_bonjour_service("_lanclip._tcp", NULL);
        nw_browser_t browser = nw_browser_create(descriptor, NULL);
        if (browser == nil) {
            atomic_store(&lanclip_permission_state, 2);
            return;
        }
        nw_browser_set_queue(browser, lanclip_permission_queue);
        nw_browser_set_state_changed_handler(browser, ^(nw_browser_state_t state, nw_error_t error) {
            if (browser != lanclip_permission_browser) { return; }
            if (state == nw_browser_state_ready) {
                atomic_store(&lanclip_permission_state, 1);
            } else if (state == nw_browser_state_failed) {
                atomic_store(&lanclip_permission_state, 2);
            } else if (state == nw_browser_state_waiting) {
                // On macOS Local Network privacy denial the browser waits with a policy
                // or POSIX error instead of becoming ready. A missing network also lands
                // here transiently; the UI describes the state as denied-or-unavailable.
                if (error != NULL) { atomic_store(&lanclip_permission_state, 2); }
            } else if (state == nw_browser_state_cancelled) {
                atomic_store(&lanclip_permission_state, 0);
            }
        });
        lanclip_permission_browser = browser;
        nw_browser_start(browser);
    });
}

int lanclip_local_network_permission_status(void) {
    return atomic_load(&lanclip_permission_state);
}
