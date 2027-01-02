// Says which services and drivers of the system this process can reach.
#include <IOKit/IOKitLib.h>
#include <servers/bootstrap.h>
#include <stdio.h>

int main(void) {
    const char *services[] = {
        "com.apple.audio.AudioComponentRegistrar", "com.apple.audio.audiohald", "com.apple.audio.coreaudiod",
        "com.apple.cfprefsd.daemon", "com.apple.cfprefsd.agent", "com.apple.coreservices.launchservicesd",
        "com.apple.CoreServices.coreservicesd", "com.apple.lsd.mapdb", "com.apple.pasteboard.1",
        "com.apple.pboard", "com.apple.SecurityServer", "com.apple.securityd.xpc", "com.apple.tccd",
        "com.apple.tccd.system", "com.apple.windowserver.active", "com.apple.windowmanager.server",
        "com.apple.dock.server", "com.apple.system.opendirectoryd.libinfo", "com.apple.system.notification_center",
        "com.apple.system.logger", "com.apple.logd", "com.apple.FileCoordination", "com.apple.metadata.mds",
        "com.apple.cmio.registerassistantservice", "com.apple.coremedia.videodecoder",
        "com.apple.fonts", "com.apple.FontObjectsServer", "com.apple.dnssd.service", "com.apple.nsurlsessiond",
    };
    for (size_t i = 0; i < sizeof services / sizeof *services; i++) {
        mach_port_t port = MACH_PORT_NULL;
        if (bootstrap_look_up(bootstrap_port, services[i], &port) == KERN_SUCCESS) printf("service %s\n", services[i]);
    }
    const char *drivers[] = {
        "IOSurfaceRoot", "IOAccelerator", "IOHIDSystem", "IOFramebuffer", "IOMobileFramebuffer", "AppleAVD",
        "AppleAVE2Driver", "AppleJPEGDriver", "H11ANEIn", "AppleSMC", "IOPMrootDomain", "IOAudioEngine",
        "AppleKeyStore", "IOBluetoothHCIController", "IONVMeController",
    };
    for (size_t i = 0; i < sizeof drivers / sizeof *drivers; i++) {
        io_service_t service = IOServiceGetMatchingService(kIOMainPortDefault, IOServiceMatching(drivers[i]));
        for (uint32_t type = 0; service && type < 8; type++) {
            io_connect_t connection = IO_OBJECT_NULL;
            if (IOServiceOpen(service, mach_task_self(), type, &connection) != KERN_SUCCESS) continue;
            printf("driver %s\n", drivers[i]);
            IOServiceClose(connection);
            break;
        }
    }
    printf("done\n");
}
