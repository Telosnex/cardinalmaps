#import "GeneratedPluginRegistrant.h"
#import <mach/mach.h>
#import <os/proc.h>
#import <stdbool.h>

// routing_flutter/src/session_log.rs copies the message before returning.
// A negative generation means there's no active recording.
int64_t cardinal_nav_log_generation(void);
void cardinal_nav_log_swift(int64_t generation, const char * _Nonnull message, bool warning);

static inline int64_t cardinal_footprint_bytes(void) {
  task_vm_info_data_t info = {0};
  mach_msg_type_number_t count = TASK_VM_INFO_COUNT;
  kern_return_t result = task_info(mach_task_self(), TASK_VM_INFO, (task_info_t)&info, &count);
  if (result != KERN_SUCCESS || count < TASK_VM_INFO_REV1_COUNT) return -1;
  return (int64_t)info.phys_footprint;
}
