#include "CMach.h"
#include <servers/bootstrap.h>

mach_port_t underlay_check_in(const char *name, kern_return_t *kr) {
    mach_port_t port = MACH_PORT_NULL;
    *kr = bootstrap_check_in(bootstrap_port, name, &port);
    return *kr == KERN_SUCCESS ? port : MACH_PORT_NULL;
}
