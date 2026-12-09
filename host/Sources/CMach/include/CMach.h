#pragma once
#include <mach/mach.h>

// Checks in the Mach service `name` and returns its receive right, or
// MACH_PORT_NULL with `*kr` set.
mach_port_t underlay_check_in(const char *name, kern_return_t *kr);
