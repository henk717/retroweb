# v90d/vfc - V.FC at 14400 to 28800 bit/s: host tests and ARM cross tests under qemu.

CC      ?= cc
CFLAGS  ?= -std=c99 -O2 -Wall -Wextra -Werror -D_POSIX_C_SOURCE=200809L
BUILD   := build

# Cross toolchain for the ARM926 target (the top level's default)
ARM_CC  ?= $(firstword $(wildcard $(CURDIR)/../../toolchains/armv5-eabi--uclibc--*/bin/arm-linux-gcc) \
                       $(wildcard $(CURDIR)/../toolchain/*/bin/arm-linux-gcc) arm-linux-gcc)
QEMU    ?= qemu-arm-static

INC     := -I. -I../test -I../sim -I../modem -I../v34
# the library's sources here, and what they use of the tree: V.34's shell
# mapper (v34_shell.c), and for the receiver the QAM core and the sine table;
# the echo canceller and its delay's measurement (ec.c, ecdly.c)
LIB_SRC := vfc_tabs.c vfc_s800_tabs.c vfc_code.c vfc_mod.c vfc_trn.c vfc_rx.c vfc_s800.c vfc_ans.c vfc_call.c ../v34/v34_shell.c ../modem/ansam.c \
           ../v34/v34_train.c ../v34/v34_core.c ../v34/v34_constel.c ../modem/qamrx.c ../modem/v34train.c ../modem/sintab.c ../modem/v34_tabs.c ../modem/probe.c ../modem/ec.c ../modem/ecdly.c ../modem/tonedet.c
LIB_HDR := vfc.h vfc_priv.h vfc_s800.h vfc_ans.h vfc_call.h ../modem/ec.h ../modem/ecdly.h ../modem/supnote.h ../modem/callev.h ../modem/tonedet.h ../modem/ansam.h ../v34/v34.h ../v34/v34_priv.h ../modem/qamrx.h ../modem/v34train.h ../modem/probe.h
# test side (double allowed): the line (sim/v32line) and what it needs
SIM_SRC := ../sim/v32line.c ../sim/g711.c ../sim/noise.c ../sim/filt.c ../sim/resamp.c ../sim/channel.c ../sim/vfccall.c
TST_HDR := test/tv.h ../test/test.h
DATA    := -DVFC_DATA_DIR="\"$(CURDIR)/test/data\""
TESTS   := test_code test_mod test_trn test_rx test_s800 test_ans test_call test_id

.PHONY: all test test-arm tables clean build-tests build-tests-arm print-tests print-tests-arm replay cost
all: test

$(BUILD):
	@mkdir -p $(BUILD)

# the sources compiled once, into an archive each test links (../x.c
# compiles to up/x.o), for the host and for ARM_CC
T_FLAGS    = $(CFLAGS) $(EXTRA_CPPFLAGS) $(INC)
T_OBJ     := $(patsubst %.c,$(BUILD)/tobj/%.o,$(subst ../,up/,$(LIB_SRC) $(SIM_SRC)))
ARM_T_OBJ := $(patsubst %.c,$(BUILD)/arm/tobj/%.o,$(subst ../,up/,$(LIB_SRC) $(SIM_SRC)))
ar_for     = $(firstword $(foreach a,$(patsubst %gcc,%ar,$(filter %gcc,$(1))),$(shell command -v $(a))) ar)
$(BUILD)/tobj/%.o: %.c $(LIB_HDR)
	@mkdir -p $(dir $@)
	$(CC) $(T_FLAGS) -c -o $@ $<
$(BUILD)/tobj/up/%.o: ../%.c $(LIB_HDR)
	@mkdir -p $(dir $@)
	$(CC) $(T_FLAGS) -c -o $@ $<
$(BUILD)/arm/tobj/%.o: %.c $(LIB_HDR)
	@mkdir -p $(dir $@)
	$(ARM_CC) $(T_FLAGS) -c -o $@ $<
$(BUILD)/arm/tobj/up/%.o: ../%.c $(LIB_HDR)
	@mkdir -p $(dir $@)
	$(ARM_CC) $(T_FLAGS) -c -o $@ $<
$(BUILD)/libtest.a: $(T_OBJ)
	rm -f $@ && $(call ar_for,$(CC)) rcs $@ $(T_OBJ)
$(BUILD)/arm/libtest.a: $(ARM_T_OBJ)
	rm -f $@ && $(call ar_for,$(ARM_CC)) rcs $@ $(ARM_T_OBJ)

$(BUILD)/test_%: test/test_%.c $(BUILD)/libtest.a $(LIB_HDR) $(TST_HDR) | $(BUILD)
	$(CC) $(T_FLAGS) $(DATA) -o $@ $< $(BUILD)/libtest.a -lm
$(BUILD)/arm_test_%: test/test_%.c $(BUILD)/arm/libtest.a $(LIB_HDR) $(TST_HDR) | $(BUILD)
	$(ARM_CC) $(T_FLAGS) $(DATA) -static -o $@ $< $(BUILD)/arm/libtest.a -lm

test: $(addprefix $(BUILD)/,$(TESTS))
	@echo "== running host tests =="
	@fail=0; for t in $(TESTS); do $(abspath $(BUILD))/$$t || fail=1; done; \
	 if [ $$fail -eq 0 ]; then echo "ALL TESTS PASS"; else echo "TESTS FAILED"; exit 1; fi

test-arm: $(addprefix $(BUILD)/arm_,$(TESTS))
	@echo "== running ARM tests under $(QEMU) =="
	@if $(CURDIR)/../tools/par-run.sh $(abspath $(BUILD))/arm_log "$(QEMU)" "[arm]" $(addprefix $(abspath $(BUILD))/arm_,$(TESTS)); \
	 then echo "ALL ARM TESTS PASS"; else echo "ARM TESTS FAILED"; exit 1; fi

tables:
	python3 tools/gen_tabs.py > vfc_tabs.c
	python3 tools/gen_s800.py lib > vfc_s800_tabs.c
	python3 tools/gen_s800.py sim > ../sim/vfccall_tabs.c

# the test programs built, not run; their paths (the top level's one pool)
build-tests: $(addprefix $(BUILD)/,$(TESTS))
build-tests-arm: $(addprefix $(BUILD)/arm_,$(TESTS))
print-tests:
	@for t in $(TESTS); do echo $(abspath $(BUILD))/$$t; done
print-tests-arm:
	@for t in $(TESTS); do echo $(abspath $(BUILD))/arm_$$t; done

clean:
	rm -rf $(BUILD)

# the answerer's receiver on recorded calls (test/test_replay.c), and our
# 800-baud synthesis against the spec's reference waveforms, both kept out
# of the tree: VFC_CAPS=<dir> (default ../test/fixtures/extra), VFC_REF=<dir>
# (default VFC_CAPS); not in test
VFC_CAPS ?= $(CURDIR)/../test/fixtures/extra
VFC_REF  ?= $(VFC_CAPS)
replay: $(BUILD)/test_replay
	VFC_CAPS=$(VFC_CAPS) VFC_REF=$(VFC_REF) $(abspath $(BUILD))/test_replay

# the answerer's ARM instructions a second in data mode (test/bench_vfc.c):
# a call recorded on the host, the answerer replayed on it under qemu, the
# host's and the target's hashes compared, then counted from 1 s to 3 s
# into data mode (../tools/armcount.sh -m; COUNTER=qemu, the official
# count, by default); COST_BPS=<rate>: the caller at that rate (bench_vfc -r)
COUNTER ?= qemu
COST_BPS ?=
cost: $(BUILD)/test_bench_vfc $(BUILD)/arm_test_bench_vfc
	@r=$(abspath $(BUILD))/bench_vfc.rec; $(abspath $(BUILD))/test_bench_vfc -r $$r $(COST_BPS) || exit 1; \
	 h=$$($(abspath $(BUILD))/test_bench_vfc -p $$r); a=$$($(QEMU) $(abspath $(BUILD))/arm_test_bench_vfc -p $$r); \
	 [ "$$h" = "$$a" ] || { echo "bench_vfc -p: host '$$h', target '$$a'"; exit 1; }; echo "$$h"; \
	 pc=$$(nm $(abspath $(BUILD))/arm_test_bench_vfc | sed -n 's/^\([0-9a-f]*\) T bench_vfc_mark$$/\1/p'); \
	 c=$$(QEMU='$(QEMU)' COUNTER='$(COUNTER)' sh $(CURDIR)/../tools/armcount.sh -m $$pc $(abspath $(BUILD))/arm_test_bench_vfc -p $$r | awk '{ print $$2 + 0 }'); \
	 echo "V.FC answerer, data mode both ways: $$((c / 2)) ARM instructions a second"
$(BUILD)/test_bench_vfc: test/bench_vfc.c $(BUILD)/libtest.a $(LIB_HDR) | $(BUILD)
	$(CC) $(T_FLAGS) -o $@ $< $(BUILD)/libtest.a -lm
$(BUILD)/arm_test_bench_vfc: test/bench_vfc.c $(BUILD)/arm/libtest.a $(LIB_HDR) | $(BUILD)
	$(ARM_CC) $(T_FLAGS) -static -o $@ $< $(BUILD)/arm/libtest.a -lm
