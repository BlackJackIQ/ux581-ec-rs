KDIR ?= /lib/modules/$(shell uname -r)/build
LLVM ?= 1
KRUSTFLAGS ?= -C codegen-units=1
export RUSTUP_TOOLCHAIN ?= nightly

all:
	$(MAKE) -C $(KDIR) M=$(CURDIR) LLVM=$(LLVM) KRUSTFLAGS="$(KRUSTFLAGS)" modules

clean:
	$(MAKE) -C $(KDIR) M=$(CURDIR) LLVM=$(LLVM) clean

install:
	$(MAKE) -C $(KDIR) M=$(CURDIR) LLVM=$(LLVM) modules_install
	depmod -a
