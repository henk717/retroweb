# Build the RetroWeb modem DSP sidecar.
#
# The sidecar links libv90modem, which is GPL-2.0-or-later, and is therefore
# a separate program: RetroWeb itself stays MIT/Apache-2.0 and only speaks a
# framed pipe protocol to this process.
#
#   make V90MODEM_DIR=/path/to/libv90modem
#
# The library is built first if it is not there yet.

V90MODEM_DIR ?= ../../virtual-modem/libv90modem
CC           ?= cc
CFLAGS       ?= -O2 -std=c99 -Wall -Wextra
CPPFLAGS     += -I$(V90MODEM_DIR)/include
LDLIBS       += $(V90MODEM_DIR)/build/libv90modem.a -lm

TARGET       ?= retroweb-modem-dsp

.PHONY: all lib clean

all: $(TARGET)

$(V90MODEM_DIR)/build/libv90modem.a:
	$(MAKE) -C $(V90MODEM_DIR) lib

lib: $(V90MODEM_DIR)/build/libv90modem.a

$(TARGET): retroweb-modem-dsp.c $(V90MODEM_DIR)/build/libv90modem.a
	$(CC) $(CFLAGS) $(CPPFLAGS) -o $@ $< $(LDLIBS)

clean:
	rm -f $(TARGET)
