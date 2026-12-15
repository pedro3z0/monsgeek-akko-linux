HAVE_ARM_GCC := $(shell which arm-none-eabi-gcc 2>/dev/null)

# Windows has no `python3` shim; prefer it where it exists and fall back to
# `python`. Override on the command line if neither resolves (e.g. `py -3`).
PYTHON ?= $(shell command -v python3 >/dev/null 2>&1 && echo python3 || echo python)

ifeq ($(HAVE_ARM_GCC),)
CC      := clang --target=thumbv7em-none-eabi
AS      := clang --target=thumbv7em-none-eabi
LD      := ld.lld
OBJCOPY := llvm-objcopy
OBJDUMP := llvm-objdump
else
PREFIX  := arm-none-eabi-
CC      := $(PREFIX)gcc
AS      := $(PREFIX)gcc
LD      := $(PREFIX)ld
OBJCOPY := $(PREFIX)objcopy
OBJDUMP := $(PREFIX)objdump
endif

SHARED  := ../../../patch
CFLAGS  := -mcpu=cortex-m4 -mthumb -mfloat-abi=hard -mfpu=fpv4-sp-d16 \
           -Os -nostdlib -ffreestanding -Wall \
           -I$(SHARED)
ASFLAGS := -mcpu=cortex-m4 -mthumb -mfloat-abi=hard -mfpu=fpv4-sp-d16 \
           -nostdlib -ffreestanding

LDSCRIPT := patch.ld
FIRMWARE := ../fw_at32.bin

# ── Framework-based build ────────────────────────────────────────────────────
HOOK_OBJS := hooks_gen.o handlers.o

.PHONY: all clean patch disasm validate

all: hook.bin

# Generate stubs from hook definitions
hooks_gen.S: hooks.py $(SHARED)/hook_framework.py $(FIRMWARE)
	$(PYTHON) hooks.py generate

%.o: %.S
	$(AS) $(ASFLAGS) -c $< -o $@

# C handlers compiled separately. Local headers are dependencies too: without
# them a header-only logic change silently reused a stale object.
PATCH_HEADERS := $(wildcard *.h)
handlers.o: handlers.c $(PATCH_HEADERS)
	$(CC) $(CFLAGS) -c handlers.c -o $@

hook.elf: $(HOOK_OBJS) $(LDSCRIPT)
	$(LD) -T $(LDSCRIPT) $(HOOK_OBJS) -o $@

hook.bin: hook.elf
	$(OBJCOPY) -O binary --only-section=.text --only-section=.rodata $< $@
	$(OBJCOPY) -O binary --only-section=.cold_adc $< cold_adc.bin
	$(OBJCOPY) -O binary --only-section=.dead_exit $< dead_exit.bin
	$(OBJCOPY) -O binary --only-section=.dead2 $< dead2.bin
	$(OBJCOPY) -O binary --only-section=.text2 $< text2.bin

disasm: hook.elf
	$(OBJDUMP) -d $<

validate: $(FIRMWARE)
	$(PYTHON) hooks.py validate

# Apply trampolines to firmware
patch: hook.bin $(FIRMWARE)
	$(PYTHON) hooks.py patch

clean:
	$(PYTHON) -c "import os; [os.remove(f) for f in ['hooks_gen.o','handlers.o','hook.elf','hook.bin','cold_adc.bin','dead_exit.bin','dead2.bin','text2.bin','hooks_gen.S','../fw_at32_patched.bin'] if os.path.exists(f)]"
