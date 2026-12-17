#include "InstructionDecoder.hpp"
#include "../hw/BIOS.hpp"
#include "../hw/DOS.hpp"
#include "../hw/IOBus.hpp"
#include "../utils/Logger.hpp"

#include <bit>
#include <cmath>
#include <cstring>
#include <limits>

namespace fador::cpu {

InstructionDecoder::InstructionDecoder(CPU &cpu, memory::MemoryBus &memory,
                                       hw::IOBus &iobus, hw::BIOS &bios,
                                       hw::DOS &dos)
    : m_cpu(cpu), m_memory(memory), m_iobus(iobus), m_bios(bios), m_dos(dos),
  m_hasPrefix66(false), m_hasPrefix67(false),
      m_hasRepnz(false), m_hasRepz(false), m_segmentOverride(0xFF),
      m_cachedSegStateVersion(0),
      m_currentEA(0), m_currentOffset(0), m_currentEASegment(DS),
      m_eaResolved(false) {
  m_cpu.setMemoryBus(&m_memory);
  syncSegments();
}

ModRM InstructionDecoder::decodeModRM(uint8_t byte) {
  return {static_cast<uint8_t>((byte >> 6) & 0x03),
          static_cast<uint8_t>((byte >> 3) & 0x07),
          static_cast<uint8_t>(byte & 0x07)};
}

void InstructionDecoder::syncSegmentCacheIfNeeded() {
  if (m_cachedSegStateVersion != m_cpu.getSegmentStateVersion()) {
    syncSegments();
  }
}

bool InstructionDecoder::tryFastRepMovs(uint32_t elementSize) {
  uint32_t count = m_hasPrefix67 ? m_cpu.getReg32(ECX) : m_cpu.getReg16(CX);
  if (count == 0) {
    return true;
  }

  if (m_cpu.directionFlag()) {
    return false;
  }

  constexpr uint32_t MAX_REP_BATCH = 4096;
  uint32_t iterations = count > MAX_REP_BATCH ? MAX_REP_BATCH : count;
  uint8_t srcSeg = (m_segmentOverride != 0xFF) ? m_segmentOverride : DS;
  uint32_t srcOff = m_hasPrefix67 ? m_cpu.getReg32(ESI) : m_cpu.getReg16(SI);
  uint32_t dstOff = m_hasPrefix67 ? m_cpu.getReg32(EDI) : m_cpu.getReg16(DI);
  bool decrement = m_cpu.directionFlag();
  uint32_t srcStart = srcOff;
  uint32_t dstStart = dstOff;
  uint64_t startSpan =
      static_cast<uint64_t>(elementSize) * static_cast<uint64_t>(iterations - 1);

  if (decrement) {
    if (startSpan > srcOff || startSpan > dstOff) {
      return false;
    }
    srcStart -= static_cast<uint32_t>(startSpan);
    dstStart -= static_cast<uint32_t>(startSpan);
  } else {
    uint64_t addressLimit = m_hasPrefix67 ? 0xFFFFFFFFull : 0xFFFFull;
    if (static_cast<uint64_t>(srcOff) + startSpan > addressLimit ||
        static_cast<uint64_t>(dstOff) + startSpan > addressLimit) {
      return false;
    }
  }

  uint32_t byteCount = iterations * elementSize;
  uint32_t srcPhysStart = m_segBase[srcSeg] + srcStart;
  uint32_t dstPhysStart = m_segBase[ES] + dstStart;

  // Forward overlapping MOVS must observe bytes written earlier in the same
  // instruction. A bulk memmove would preserve the original source bytes
  // instead, which breaks packed executable decompressors.
  if (dstPhysStart > srcPhysStart && dstPhysStart < srcPhysStart + byteCount) {
    return false;
  }

  uint8_t *srcPtr =
      m_memory.lcontiguousAccess(srcPhysStart, byteCount);
  if (srcPtr == nullptr)
    return false;
  uint8_t *dstPtr =
      m_memory.lcontiguousAccess(dstPhysStart, byteCount);
  if (dstPtr != nullptr) {
    std::memmove(dstPtr, srcPtr, byteCount);
  } else if (!m_memory.lwriteVgaElements(dstPhysStart, srcPtr, 0, elementSize,
                                         iterations)) {
    // RAM to the VGA window (mode 13h / Mode X blits) in bulk; anything
    // else goes element by element.
    return false;
  }
  m_cpu.addGuestCycles(iterations * m_cycleTable[512 + 0xA4]);

  uint32_t remaining = count - iterations;
  if (m_hasPrefix67) {
    m_cpu.setReg32(ECX, remaining);
    m_cpu.setReg32(ESI, decrement ? srcOff - byteCount : srcOff + byteCount);
    m_cpu.setReg32(EDI, decrement ? dstOff - byteCount : dstOff + byteCount);
  } else {
    m_cpu.setReg16(CX, static_cast<uint16_t>(remaining));
    m_cpu.setReg16(SI, static_cast<uint16_t>(decrement ? srcOff - byteCount
                                                       : srcOff + byteCount));
    m_cpu.setReg16(DI, static_cast<uint16_t>(decrement ? dstOff - byteCount
                                                       : dstOff + byteCount));
  }

  if (remaining != 0) {
    m_cpu.setEIP(m_instrStartEIP);
  }
  return true;
}

// REP STOSB/W/D into plain RAM with DF=0: one batch (same size as the
// element-wise loop, so instruction counts are unchanged) becomes a single
// pattern fill.  Falls back to the element-wise loop for VGA memory, write
// tracing, page-crossing ranges with paging on, and offset wrap-around.
bool InstructionDecoder::tryFastRepStos(uint32_t elementSize) {
  const uint32_t count =
      m_hasPrefix67 ? m_cpu.getReg32(ECX) : m_cpu.getReg16(CX);
  if (count == 0)
    return true;
  if (m_cpu.directionFlag())
    return false;

  constexpr uint32_t MAX_REP_BATCH = 4096;
  const uint32_t iterations = count > MAX_REP_BATCH ? MAX_REP_BATCH : count;
  const uint32_t dstOff =
      m_hasPrefix67 ? m_cpu.getReg32(EDI) : m_cpu.getReg16(DI);
  const uint64_t startSpan =
      static_cast<uint64_t>(elementSize) * static_cast<uint64_t>(iterations - 1);
  const uint64_t addressLimit = m_hasPrefix67 ? 0xFFFFFFFFull : 0xFFFFull;
  if (static_cast<uint64_t>(dstOff) + startSpan > addressLimit)
    return false;

  uint32_t pattern;
  if (elementSize == 1)
    pattern = m_cpu.getReg8(AL) * 0x01010101u;
  else if (elementSize == 2)
    pattern = m_cpu.getReg16(AX) * 0x00010001u;
  else
    pattern = m_cpu.getReg32(EAX);

  const uint32_t byteCount = iterations * elementSize;
  // RAM fills and VGA-window fills (in bulk) both charge the per-element
  // cycles of the element-wise loop they replace.
  if (!m_memory.lfillPattern(m_segBase[ES] + dstOff, byteCount, pattern) &&
      !m_memory.lwriteVgaElements(m_segBase[ES] + dstOff, nullptr, pattern,
                                  elementSize, iterations))
    return false;
  m_cpu.addGuestCycles(iterations *
                       m_cycleTable[512 + (elementSize == 1 ? 0xAA : 0xAB)]);

  const uint32_t remaining = count - iterations;
  if (m_hasPrefix67) {
    m_cpu.setReg32(ECX, remaining);
    m_cpu.setReg32(EDI, dstOff + byteCount);
  } else {
    m_cpu.setReg16(CX, static_cast<uint16_t>(remaining));
    m_cpu.setReg16(DI, static_cast<uint16_t>(dstOff + byteCount));
  }
  if (remaining != 0)
    m_cpu.setEIP(m_instrStartEIP);
  return true;
}

// Bulk REP MOVS / REP STOS fast paths (kept out of line so the hot
// stepInstruction() stays small).
#if defined(_MSC_VER) && !defined(__clang__)
__declspec(noinline)
#else
__attribute__((noinline))
#endif
bool InstructionDecoder::tryFastRepString(uint8_t opcode) {
  if (m_cpu.dataBreakpoints() != 0)
    return false; // element by element, so the MemoryBus sees each access
  switch (opcode) {
  case 0xA4:
    return tryFastRepMovs(1);
  case 0xA5:
    return tryFastRepMovs(m_hasPrefix66 ? 4u : 2u);
  case 0xAA:
    return tryFastRepStos(1);
  case 0xAB:
    return tryFastRepStos(m_hasPrefix66 ? 4u : 2u);
  default:
    return false;
  }
}

bool InstructionDecoder::currentOperandSize32() const {
  // m_hasPrefix66 already holds the *effective* operand size for the
  // current instruction (CS default size XOR the 0x66 prefix), so it must
  // not be XORed against the code-segment size a second time.
  return m_hasPrefix66;
}

SIB InstructionDecoder::decodeSIB(uint8_t byte) {
  return {static_cast<uint8_t>((byte >> 6) & 0x03),
          static_cast<uint8_t>((byte >> 3) & 0x07),
          static_cast<uint8_t>(byte & 0x07)};
}

uint32_t InstructionDecoder::getEffectiveAddress16(const ModRM &modrm) {
  if (m_eaResolved)
    return m_currentEA;

  uint16_t addr = 0;
  uint8_t defaultSeg = DS;

  if (modrm.mod == 0 && modrm.rm == 6) {
    addr = fetch16();
  } else {
    switch (modrm.rm) {
    case 0:
      addr = m_cpu.getReg16(BX) + m_cpu.getReg16(SI);
      break;
    case 1:
      addr = m_cpu.getReg16(BX) + m_cpu.getReg16(DI);
      break;
    case 2:
      addr = m_cpu.getReg16(BP) + m_cpu.getReg16(SI);
      defaultSeg = SS;
      break;
    case 3:
      addr = m_cpu.getReg16(BP) + m_cpu.getReg16(DI);
      defaultSeg = SS;
      break;
    case 4:
      addr = m_cpu.getReg16(SI);
      break;
    case 5:
      addr = m_cpu.getReg16(DI);
      break;
    case 6:
      addr = m_cpu.getReg16(BP);
      defaultSeg = SS;
      break;
    case 7:
      addr = m_cpu.getReg16(BX);
      break;
    }

    if (modrm.mod == 1) {
      addr += static_cast<int8_t>(fetch8());
    } else if (modrm.mod == 2) {
      addr += fetch16(); // 16-bit mode disp16
    }
  }

  uint8_t seg = (m_segmentOverride != 0xFF) ? m_segmentOverride : defaultSeg;
  m_currentOffset = addr;
  m_currentEASegment = seg;
  m_currentEA = m_segBase[seg] + m_currentOffset;
  m_eaResolved = true;
  m_cpu.addGuestCycles(m_cpu.memOperandCycles());
  return m_currentEA;
}

uint32_t InstructionDecoder::getEffectiveAddress32(const ModRM &modrm) {
  if (m_eaResolved)
    return m_currentEA;

  uint32_t addr = 0;
  uint8_t defaultSeg = DS;

  if (modrm.rm == 4) { // SIB byte follows
    SIB sib = decodeSIB(fetch8());
    uint32_t base = 0;
    if (sib.base == 5) {
      if (modrm.mod == 0)
        base = fetch32();
      else {
        base = m_cpu.getReg32(EBP);
        defaultSeg = SS;
      }
    } else {
      base = m_cpu.getReg32(sib.base);
      if (sib.base == ESP || sib.base == EBP)
        defaultSeg = SS;
    }

    uint32_t index = (sib.index == 4) ? 0 : m_cpu.getReg32(sib.index);
    addr = base + (index << sib.scale);
  } else {
    if (modrm.mod == 0 && modrm.rm == 5) {
      addr = fetch32();
    } else {
      addr = m_cpu.getReg32(modrm.rm);
      if (modrm.rm == ESP || modrm.rm == EBP)
        defaultSeg = SS;
    }
  }

  if (modrm.mod == 1) {
    addr += static_cast<int32_t>(static_cast<int8_t>(fetch8()));
  } else if (modrm.mod == 2) {
    addr += fetch32();
  }

  uint8_t seg = (m_segmentOverride != 0xFF) ? m_segmentOverride : defaultSeg;
  m_currentOffset = addr;
  m_currentEASegment = seg;
  m_currentEA = m_segBase[seg] + m_currentOffset;
  m_eaResolved = true;
  m_cpu.addGuestCycles(m_cpu.memOperandCycles());
  return m_currentEA;
}

uint32_t InstructionDecoder::readModRM32(const ModRM &modrm) {
  if (modrm.mod == 3)
    return m_cpu.getReg32(modrm.rm);
  return m_memory.lread32(m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                       : getEffectiveAddress16(modrm));
}

uint16_t InstructionDecoder::readModRM16(const ModRM &modrm) {
  if (modrm.mod == 3)
    return m_cpu.getReg16(modrm.rm);
  return m_memory.lread16(m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                       : getEffectiveAddress16(modrm));
}

uint8_t InstructionDecoder::readModRM8(const ModRM &modrm) {
  if (modrm.mod == 3)
    return m_cpu.getReg8(modrm.rm);
  return m_memory.lread8(m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                      : getEffectiveAddress16(modrm));
}

void InstructionDecoder::writeModRM32(const ModRM &modrm, uint32_t value) {
  if (modrm.mod == 3) {
    m_cpu.setReg32(modrm.rm, value);
  } else {
    m_memory.lwrite32(m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                   : getEffectiveAddress16(modrm),
                     value);
  }
}

void InstructionDecoder::writeModRM16(const ModRM &modrm, uint16_t value) {
  if (modrm.mod == 3) {
    m_cpu.setReg16(modrm.rm, value);
  } else {
    m_memory.lwrite16(m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                   : getEffectiveAddress16(modrm),
                     value);
  }
}

void InstructionDecoder::writeModRM8(const ModRM &modrm, uint8_t value) {
  if (modrm.mod == 3) {
    m_cpu.setReg8(modrm.rm, value);
  } else {
    m_memory.lwrite8(m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                  : getEffectiveAddress16(modrm),
                    value);
  }
}

// MUL/IMUL: CF and OF report whether the upper half of the product is
// significant; SF/ZF/AF/PF are architecturally undefined and left alone.
void InstructionDecoder::setMulOverflow(bool overflow) {
  m_cpu.setArithFlags(FLAG_CARRY | FLAG_OVERFLOW,
                      overflow ? FLAG_CARRY | FLAG_OVERFLOW : 0u);
}

// Shift/rotate group (C0/C1/D0-D3, /op): result and flags.  Only the flags
// the operation writes are set; AF (and SF ZF PF for rotates, OF for
// rotates/SHL by more than one) keep their values, including a pending
// lazy record.
uint32_t InstructionDecoder::shiftRotate(uint8_t op, uint32_t val, uint8_t c,
                                         int size) {
  c &= 0x1F;
  if (c == 0)
    return val;
  const uint32_t mask = (size == 8)    ? 0xFFu
                        : (size == 16) ? 0xFFFFu
                                       : 0xFFFFFFFFu;
  val &= mask;
  bool cf;
  uint32_t written = FLAG_CARRY, value = 0;
  auto setOF = [&](bool of) {
    written |= FLAG_OVERFLOW;
    if (of)
      value |= FLAG_OVERFLOW;
  };
  switch (op & 7) {
  case 0: { // ROL
    const uint8_t ec = c % size;
    if (ec)
      val = ((val << ec) | (val >> (size - ec))) & mask;
    cf = val & 1;
    if (c == 1)
      setOF(((val >> (size - 1)) & 1) ^ cf);
    break;
  }
  case 1: { // ROR
    const uint8_t ec = c % size;
    if (ec)
      val = ((val >> ec) | (val << (size - ec))) & mask;
    cf = (val >> (size - 1)) & 1;
    if (c == 1)
      setOF(cf ^ ((val >> (size - 2)) & 1));
    break;
  }
  case 2: { // RCL
    cf = m_cpu.carryFlag();
    for (uint8_t i = 0; i < c; ++i) {
      const bool msb = (val >> (size - 1)) & 1;
      val = ((val << 1) | (cf ? 1u : 0u)) & mask;
      cf = msb;
    }
    if (c == 1)
      setOF(((val >> (size - 1)) & 1) ^ cf);
    break;
  }
  case 3: { // RCR
    cf = m_cpu.carryFlag();
    for (uint8_t i = 0; i < c; ++i) {
      const bool lsb = val & 1;
      val = ((val >> 1) | (cf ? (1u << (size - 1)) : 0u)) & mask;
      cf = lsb;
    }
    if (c == 1)
      setOF(((val >> (size - 1)) & 1) ^ ((val >> (size - 2)) & 1));
    break;
  }
  default: { // SHL/SAL, SHR, SAR
    const uint8_t sop = op & 7;
    if (sop == 4 || sop == 6) {
      // Counts above the operand size: the shift count is taken modulo 32
      // like the x86 SHR the compiler emits for it.
      cf = (val >> ((size - c) & 31)) & 1;
      val = (val << c) & mask;
      if (c == 1 && sop == 4)
        setOF(((val >> (size - 1)) & 1) ^ cf);
    } else if (sop == 5) {
      const bool oldMsb = (val >> (size - 1)) & 1;
      cf = (val >> (c - 1)) & 1;
      val = (val >> c) & mask;
      setOF(c == 1 && oldMsb);
    } else {
      const int32_t sval = (size == 8)    ? static_cast<int8_t>(val)
                           : (size == 16) ? static_cast<int16_t>(val)
                                          : static_cast<int32_t>(val);
      cf = (sval >> (c - 1)) & 1;
      val = static_cast<uint32_t>(sval >> c) & mask;
      setOF(false); // OF always 0 for SAR
    }
    written |= FLAG_ZERO | FLAG_SIGN | FLAG_PARITY;
    if (val == 0)
      value |= FLAG_ZERO;
    if (val & (1u << (size - 1)))
      value |= FLAG_SIGN;
    if (!(std::popcount(static_cast<uint8_t>(val)) & 1))
      value |= FLAG_PARITY;
    break;
  }
  }
  if (cf)
    value |= FLAG_CARRY;
  m_cpu.setArithFlags(written, value);
  return val;
}

bool InstructionDecoder::checkCondition(uint8_t cond) {
  return m_cpu.testCondition(cond);
}

// With paging on, a CPU access to a not-present page has no effect and
// leaves a pending fault in the MemoryBus.  The instruction is then undone
// (registers, flags, EIP) and #PF is delivered, so the guest's handler can
// map the page and restart it.
void InstructionDecoder::step() {
  if (m_cpu.debugStepNeeded()) [[unlikely]] {
    stepDebug();
    return;
  }
  stepChecked();
}

void InstructionDecoder::stepChecked() {
  if (!m_memory.pagingEnabled()) [[likely]] {
    stepInstruction();
    return;
  }
  std::array<uint32_t, 8> regs;
  for (int i = 0; i < 8; ++i)
    regs[i] = m_cpu.getReg32(static_cast<uint8_t>(i));
  const CPU::FlagsState flags = m_cpu.saveFlagsState();
  const uint32_t eip = m_cpu.getEIP();
  stepInstruction();
  uint32_t linear = 0, error = 0;
  if (m_memory.takePageFault(linear, error)) {
    for (int i = 0; i < 8; ++i)
      m_cpu.setReg32(static_cast<uint8_t>(i), regs[i]);
    m_cpu.restoreFlagsState(flags);
    m_instrStartEIP = eip;
    m_cpu.setCR(2, linear);
    if (currentCPL() == 3)
      error |= 4;
    else
      error &= ~4u;
    raiseException(14, error);
    // A fault while delivering the fault is not modelled further.
    m_memory.takePageFault(linear, error);
  }
}

uint64_t InstructionDecoder::run(uint64_t maxInstructions) {
  const bool burst = m_fastPathEnabled &&
                     !(utils::enabledCategories & utils::CAT_CPU);
  uint64_t executed = 0;
  while (executed < maxInstructions) {
    step();
    m_cpu.addCycles(1);
    ++executed;
    if (m_dos.isTerminated()) [[unlikely]]
      break;
    // Consecutive fast-path instructions run in a tight loop.  None of
    // them can load a segment, start an interrupt shadow, enable paging
    // or end the program, so those checks are done once per burst.
    if (burst && executed < maxInstructions && !m_memory.pagingEnabled() &&
        !m_cpu.interruptShadowActive() && !m_cpu.debugStepNeeded() &&
        m_cachedSegStateVersion == m_cpu.getSegmentStateVersion())
      executed += runFastBurst(maxInstructions - executed);
  }
  return executed;
}

uint64_t InstructionDecoder::runFastBurst(uint64_t maxInstructions) {
  const uint32_t csBase = m_segBase[CS];
  const uint8_t code32 = m_cpu.is32BitCode() ? 1 : 0;
  const uint16_t cs = m_cpu.getSegReg(CS);
  uint16_t prevCS = m_cpu.getInstructionStartCS();
  // Host address of the current code page.  Paging is off during a burst
  // and nothing in it can change A20 or the memory map, so a page that
  // MemoryBus::codeWindow() accepted stays valid until the burst ends.
  uint32_t pageLin = (csBase + m_cpu.getEIP()) & ~0xFFFu;
  const uint8_t *pageHost = m_memory.codeWindow(pageLin);
  if (pageHost == nullptr)
    return 0;
  uint64_t n = 0, cycles = 0;
  while (n < maxInstructions) {
    const uint32_t eip = m_cpu.getEIP();
    const uint32_t lin = csBase + eip;
    const DecodedInsn *e = findDecoded(lin, code32);
    if (e == nullptr || e->handler == nullptr)
      break; // not decoded yet or not a fast-path instruction
    const DecodedInsn &d = *e;
    const uint8_t *p;
    if (lin - pageLin <= 0xFF0) [[likely]] {
      p = pageHost + (lin - pageLin);
    } else {
      p = m_memory.codeWindow(lin);
      if (p == nullptr)
        break;
      pageLin = lin & ~0xFFFu;
      pageHost = p - (lin & 0xFFFu);
    }
    if (!d.matches(p) || d.wraps(eip) ||
        ((d.flags & DecodedInsn::kX87) &&
         (m_cpu.fpu().errorPending() || m_cpu.x87Gated())))
      [[unlikely]]
      break;
    // Same bookkeeping as stepInstruction().
    m_instrStartEIP = eip;
    m_cpu.setInstructionStartEIP(eip);
    m_cpu.setPrevInstructionCS(prevCS);
    m_cpu.setInstructionStartCS(cs);
    prevCS = cs;
    m_cpu.setEIP(eip + d.len);
    cycles += d.cycles;
    d.handler(*this, d);
    ++n;
  }
  m_cpu.addGuestCycles(cycles);
  m_cpu.addCycles(n);
  return n;
}

void InstructionDecoder::stepInstruction() {
  // The instruction after STI / MOV SS runs; interrupts are allowed again
  // once it has finished (unless it starts a new shadow itself).
  if (m_cpu.interruptShadowActive()) [[unlikely]]
    m_cpu.endInterruptShadow();
  syncSegmentCacheIfNeeded();

  // Read everything first, then write: interleaving the 16-bit field
  // updates caused a store-forwarding stall that cost ~30% of step().
  const uint32_t startEIP = m_cpu.getEIP();
  const uint16_t prevCS = m_cpu.getInstructionStartCS();
  const uint16_t curCS = m_cpu.getSegReg(CS);
  m_instrStartEIP = startEIP;
  m_cpu.setInstructionStartEIP(startEIP);
  m_cpu.setPrevInstructionCS(prevCS);
  m_cpu.setInstructionStartCS(curCS);

  // Predecoded fast path (FastPath.cpp); everything it does not handle
  // falls through to the decoder below.
  if (tryFastPath(startEIP)) [[likely]]
    return;

  m_hasPrefix66 = m_cpu.is32BitCode();
  m_hasPrefix67 = m_cpu.is32BitCode();
  m_hasRepnz = false;
  m_hasRepz = false;
  m_segmentOverride = 0xFF;
  m_eaResolved = false;
  uint8_t opcode = fetch8();
  // Temporary diagnostic: log the next few bytes at the instruction start
  {
    // DECODER FETCH instrumentation is noisy; keep it behind an opt-in define.
#ifdef ENABLE_DECODER_FETCH_LOG
    uint32_t phys = m_segBase[CS] + m_instrStartEIP;
    uint8_t b0 = m_memory.lread8(phys);
    uint8_t b1 = m_memory.lread8(phys + 1);
    uint8_t b2 = m_memory.lread8(phys + 2);
    LOG_CPU("DECODER FETCH: CS:EIP=0x", std::hex, m_cpu.getSegReg(CS), ":", m_instrStartEIP,
            " bytes=", std::hex, static_cast<int>(b0), " ", static_cast<int>(b1), " ", static_cast<int>(b2));
#endif
  }

  while (true) {
    switch (opcode) {
    case 0x66:
      m_hasPrefix66 = !m_hasPrefix66;
      opcode = fetch8();
      continue;
    case 0x67:
      m_hasPrefix67 = !m_hasPrefix67;
      opcode = fetch8();
      continue;
    case 0xF0:
      opcode = fetch8();
      continue; // LOCK prefix - no-op in our emulator
    case 0xF2:
      m_hasRepnz = true;
      opcode = fetch8();
      continue;
    case 0xF3:
      m_hasRepz = true;
      opcode = fetch8();
      continue;
    case 0x2E:
      m_segmentOverride = CS;
      opcode = fetch8();
      continue;
    case 0x36:
      m_segmentOverride = SS;
      opcode = fetch8();
      continue;
    case 0x3E:
      m_segmentOverride = DS;
      opcode = fetch8();
      continue;
    case 0x26:
      m_segmentOverride = ES;
      opcode = fetch8();
      continue;
    case 0x64:
      m_segmentOverride = FS;
      opcode = fetch8();
      continue;
    case 0x65:
      m_segmentOverride = GS;
      opcode = fetch8();
      continue;
    default:
      break;
    }
    break;
  }

  if (opcode == 0x0F) {
    const uint8_t opcode2 = fetch8();
    m_cpu.addGuestCycles(m_cycleTable[256 + opcode2]);
    executeOpcode0F(opcode2);
  } else {
    m_cpu.addGuestCycles(m_cycleTable[opcode]);
    // String operations repeat handling
    if (m_hasRepz || m_hasRepnz) {
      // String instructions: A4-A7, AA-AF, 6C-6F (no local table: a stack
      // array here pulled the stack protector into every step())
      const bool isStringOp = (opcode >= 0xA4 && opcode <= 0xA7) ||
                              (opcode >= 0xAA && opcode <= 0xAF) ||
                              (opcode >= 0x6C && opcode <= 0x6F);

      if (isStringOp) {
        // Execute up to a batch of iterations per step() call.
        // This prevents large REP operations (e.g. rep movsb cx=65535)
        // from blocking the main loop for seconds — the main loop
        // needs to run periodically for SDL event polling, rendering,
        // and audio generation.
        constexpr int MAX_REP_BATCH = 4096;
        // MOVS (A4/A5) and STOS (AA/AB) have bulk fast paths
        const uint8_t pair = opcode & 0xFE;
        if ((pair == 0xA4 || pair == 0xAA) && tryFastRepString(opcode)) {
          return;
        }

        int batchCount = 0;
        uint32_t iterations = 0;
        const uint32_t faults = m_faultCount;
        while (true) {
          uint32_t cx =
              m_hasPrefix67 ? m_cpu.getReg32(ECX) : m_cpu.getReg16(CX);
          if (cx == 0)
            break;

          executeOpcode(opcode);
          if (m_faultCount != faults) [[unlikely]]
            break; // e.g. #GP from the I/O permission bitmap: CX stays
          ++iterations;

          cx--;
          if (m_hasPrefix67)
            m_cpu.setReg32(ECX, cx);
          else
            m_cpu.setReg16(CX, static_cast<uint16_t>(cx));

          bool isCompare = (opcode == 0xA6 || opcode == 0xA7 ||
                            opcode == 0xAE || opcode == 0xAF);
          if (isCompare) {
            bool zf = m_cpu.zeroFlag();
            if (m_hasRepz && !zf)
              break;
            if (m_hasRepnz && zf)
              break;
          }

          if (cx == 0)
            break;

          batchCount++;
          if (batchCount >= MAX_REP_BATCH) {
            // Yield back to the main loop; rewind IP to the start
            // of the REP instruction so it re-executes next step().
            m_cpu.setEIP(m_instrStartEIP);
            break;
          }
        }
        m_cpu.addGuestCycles(iterations * m_cycleTable[512 + opcode]);
        return;
      }
    }
    executeOpcode(opcode);
  }
}

void InstructionDecoder::executeOpcode(uint8_t opcode) {
  switch (opcode) {
  case 0x90: // NOP
    break;

  case 0xCC: // INT3
    if (m_cpu.nativeProtection())
      nativeInterrupt(3, true, false, 0);
    else
      triggerInterrupt(3);
    break;

  case 0xCD: { // INT imm8
    uint8_t vec = fetch8();
    if (m_cpu.nativeProtection())
      nativeInterrupt(vec, true, false, 0, true);
    else
      triggerInterrupt(vec);
    break;
  }
  case 0xCE: { // INTO
    if (m_cpu.getEFLAGS() & 0x0800) {
      if (m_cpu.nativeProtection())
        nativeInterrupt(4, true, false, 0);
      else
        triggerInterrupt(4);
    }
    break;
  }

  case 0xCF: { // IRET/IRETD
    if (m_cpu.nativeProtection()) {
      nativeIret(m_hasPrefix66);
      break;
    }
    // Compute the physical address of the IRET source frame BEFORE popping,
    // so we can match it against stored HLE frames afterwards.
    bool iretStackIs32 = m_cpu.is32BitStack();
    uint32_t iretSP = iretStackIs32 ? m_cpu.getReg32(ESP)
                                    : static_cast<uint32_t>(m_cpu.getReg16(SP));
    uint32_t iretPhysAddr = m_cpu.getSegBase(SS) + iretSP;

    // PM handler return interception: if the thunk dispatched to a PM
    // handler (dispatchedToPM flag), intercept the handler's IRET before
    // it pops.  The handler may use the wrong IRET size (16-bit IRET in
    // 32-bit code) causing stack corruption.  We skip the normal pop and
    // restore the full original state from the HLE frame.
    //
    // Guard: verify the IRET return frame on the stack actually contains
    // our pushed origEIP:origCS.  Without this, nested interrupts that
    // return TO the PM handler (same CS) would falsely trigger the
    // interception, prematurely ending the handler and corrupting state.
    {
      const auto *pmPeek = m_cpu.peekDpmiFrameByDispatchedPM();
      if (pmPeek) {
        // Read what the IRET would pop from the stack
        uint32_t ssBase = m_cpu.getSegBase(SS);
        uint32_t curEsp = m_cpu.is32BitStack()
                              ? m_cpu.getReg32(ESP)
                              : static_cast<uint32_t>(m_cpu.getReg16(SP));
        uint32_t stackEIP = m_memory.lread32(ssBase + curEsp);
        uint16_t stackCS = static_cast<uint16_t>(
            m_memory.lread32(ssBase + curEsp + 4) & 0xFFFF);

        if (stackEIP == pmPeek->origEIP && stackCS == pmPeek->origCS) {
          // Stack matches our pushed return frame — this is the final IRET
          auto pmFrame = m_cpu.popDpmiFrameByDispatchedPM();
          loadSegment(CS, pmFrame.origCS);
          m_cpu.setEIP(pmFrame.origEIP);
          m_cpu.setEFLAGS(pmFrame.origEFLAGS);
          loadSegment(SS, pmFrame.origSS);
          m_cpu.setReg32(ESP, pmFrame.origESP);
          loadSegment(DS, pmFrame.origDS);
          loadSegment(ES, pmFrame.origES);
          // Restore GPRs + extra segments saved at TH-PM dispatch
          m_cpu.setReg32(EAX, pmFrame.savedEAX);
          m_cpu.setReg32(EBX, pmFrame.savedEBX);
          m_cpu.setReg32(ECX, pmFrame.savedECX);
          m_cpu.setReg32(EDX, pmFrame.savedEDX);
          m_cpu.setReg32(ESI, pmFrame.savedESI);
          m_cpu.setReg32(EDI, pmFrame.savedEDI);
          m_cpu.setReg32(EBP, pmFrame.savedEBP);
          loadSegment(FS, pmFrame.savedFS);
          loadSegment(GS, pmFrame.savedGS);
          LOG_CPU("PM handler IRET intercepted: vec=0x", std::hex,
                  (int)pmFrame.vector,
                  " -> CS:EIP=0x", pmFrame.origCS, ":", pmFrame.origEIP,
                  " SS:ESP=0x", pmFrame.origSS, ":", pmFrame.origESP);
          break;
        }
        // Otherwise: nested interrupt returning to PM handler — let
        // normal IRET proceed.
      }
    }

    bool useIretd = m_hasPrefix66;
    LOG_CPU("IRET: iretStackIs32=", iretStackIs32, " iretSP=0x", std::hex,
            iretSP, " iretPhys=0x", iretPhysAddr, " initialUseIretd=",
            useIretd);
    {
      auto scoreFrame = [&](uint16_t cs, uint32_t ip, uint32_t flags, bool expect32) -> int {
        if ((cs & ~7) == 0) return -100;
        uint32_t tbl = (cs & 0x04) ? m_cpu.getLDTR().base : m_cpu.getGDTR().base;
        uint32_t dLow = m_memory.lread32(tbl + (cs & ~7));
        uint32_t dHigh = m_memory.lread32(tbl + (cs & ~7) + 4);
        Descriptor d = decodeDescriptor(dLow, dHigh);

        if (d.isSystem || !(d.type & 0x08) || !d.isPresent) return -100;
        
        int score = 100;
        uint32_t limit = d.limit;
        if (ip > limit && limit > 0) return -200;
        else score += 50;
        
        if (d.is32Bit == expect32) score += 20;
        if ((flags & 0x2A) == 0x02) score += 10;
        return score;
      };


      uint32_t currentESP = m_cpu.is32BitStack() ? m_cpu.getReg32(ESP)
                                                 : m_cpu.getReg16(SP);
      uint32_t ssBase = m_cpu.getSegBase(SS);

      uint16_t cs16 = m_memory.lread16(ssBase + currentESP + 2);
      uint16_t flags16 = m_memory.lread16(ssBase + currentESP + 4);
      uint32_t ip16 = m_memory.lread16(ssBase + currentESP);

      uint16_t cs32 = m_memory.lread16(ssBase + currentESP + 4);
      uint32_t flags32 = m_memory.lread32(ssBase + currentESP + 8);
      uint32_t eip32 = m_memory.lread32(ssBase + currentESP);

      int score16 = scoreFrame(cs16, ip16, flags16, false);
      int score32 = scoreFrame(cs32, eip32, flags32, true);

      LOG_DEBUG("IRET scoring: cs16=0x", std::hex, cs16, " ip16=0x", ip16,
                " flags16=0x", flags16, " score16=", score16,
                " cs32=0x", cs32, " eip32=0x", eip32, " flags32=0x",
                flags32, " score32=", score32);

      if ((m_cpu.getCR(0) & 1) && m_cpu.getSegReg(CS) == 0x0008) {
        // Full scoring for HLE stub IRETs (original safe behaviour)
        if (score32 > score16 && score32 >= 0) {
          useIretd = true;
        } else if (score16 > score32 && score16 >= 0) {
          useIretd = false;
        } else if (score16 >= 0 && score32 >= 0 && score16 == score32) {
          useIretd = true;
        }
        LOG_DEBUG("IRET decision: useIretd=", useIretd);
      } else if ((m_cpu.getCR(0) & 1) && !useIretd &&
                 score32 >= 100 && score16 < 0) {
        // Conservative override for 16-bit thunk code doing IRET on a
        // 32-bit gate frame: the 16-bit interpretation gives clearly
        // invalid CS (null/non-code/not-present → negative score) while
        // the 32-bit one yields a valid code segment.  Only promote
        // 16→32; never demote the other direction.
        useIretd = true;
        LOG_DEBUG("IRET conservative 16→32: score16=", score16,
                  " score32=", score32);
      }
    }

    if (useIretd) {
      // IRETD — pops 32-bit EIP, CS (zero-ext), EFLAGS
      uint32_t esp = m_cpu.getReg32(ESP);
      uint32_t ssBaseLocal = m_cpu.getSegBase(SS);
      uint32_t newEip = m_memory.lread32(ssBaseLocal + esp);
      uint16_t newCs = m_memory.lread32(ssBaseLocal + esp + 4) & 0xFFFF;
      uint32_t newEflags = m_memory.lread32(ssBaseLocal + esp + 8);
      uint8_t oldCpl = m_cpu.getSegReg(CS) & 3;
      uint8_t newCpl = newCs & 3;
      bool wasV86 = (m_cpu.getEFLAGS() & 0x00020000) != 0;
      bool isV86 = (newEflags & 0x00020000) != 0;

      LOG_CPU("IRETD: oldEFLAGS=0x", std::hex, m_cpu.getEFLAGS(),
              " newEFLAGS=0x", newEflags, " newCS=0x", newCs,
              " newEIP=0x", newEip);

      if (!wasV86 && isV86) {
        uint32_t newEsp = m_memory.lread32(ssBaseLocal + esp + 12);
        uint16_t newSs = m_memory.lread32(ssBaseLocal + esp + 16) & 0xFFFF;
        uint16_t newEs = m_memory.lread32(ssBaseLocal + esp + 20) & 0xFFFF;
        uint16_t newDs = m_memory.lread32(ssBaseLocal + esp + 24) & 0xFFFF;
        uint16_t newFs = m_memory.lread32(ssBaseLocal + esp + 28) & 0xFFFF;
        uint16_t newGs = m_memory.lread32(ssBaseLocal + esp + 32) & 0xFFFF;

        writeFlags(newEflags, flagsWriteMask(true) | eflags::kVM, true);
        loadSegment(CS, newCs);
        m_cpu.setEIP(newEip);
        m_cpu.setReg32(ESP, newEsp);
        loadSegment(SS, newSs);
        loadSegment(ES, newEs);
        loadSegment(DS, newDs);
        loadSegment(FS, newFs);
        loadSegment(GS, newGs);
      } else {
        writeFlags(newEflags, flagsWriteMask(true), true);
        loadSegment(CS, newCs);
        m_cpu.setEIP(newEip);
        if (newCpl > oldCpl && (m_cpu.getCR(0) & 1)) {
          uint32_t newEsp = m_memory.lread32(ssBaseLocal + esp + 12);
          uint16_t newSs = m_memory.lread32(ssBaseLocal + esp + 16) & 0xFFFF;
          m_cpu.setReg32(ESP, newEsp);
          loadSegment(SS, newSs);
        } else {
          m_cpu.setReg32(ESP, esp + 12);
        }
      }
    } else {
      // 16-bit IRET: pops IP (16), CS (16), FLAGS (16).
      // Stack address size comes from SS.B, not the operand size.
      bool iretStack32 = m_cpu.is32BitStack();
      uint32_t sp = iretStack32 ? m_cpu.getReg32(ESP)
                                : static_cast<uint32_t>(m_cpu.getReg16(SP));
      uint32_t ssBaseLocal2 = m_cpu.getSegBase(SS);
      uint16_t newIp = m_memory.lread16(ssBaseLocal2 + sp);
      uint16_t newCs = m_memory.lread16(ssBaseLocal2 + sp + 2);
      uint16_t newFlags = m_memory.lread16(ssBaseLocal2 + sp + 4);
      uint8_t oldCpl = m_cpu.getSegReg(CS) & 3;
      uint8_t newCpl = newCs & 3;

      LOG_CPU("IRET (16-bit): oldEFLAGS=0x", std::hex, m_cpu.getEFLAGS(),
              " newFlags=0x", newFlags, " newCS=0x", newCs,
              " newIP=0x", newIp);

      writeFlags(newFlags, flagsWriteMask(true), false);
      loadSegment(CS, newCs);
      m_cpu.setEIP(newIp);

      if (newCpl > oldCpl && (m_cpu.getCR(0) & 1)) {
        uint16_t newSp = m_memory.lread16(ssBaseLocal2 + sp + 6);
        uint16_t newSs = m_memory.lread16(ssBaseLocal2 + sp + 8);
        if (iretStack32)
          m_cpu.setReg32(ESP, newSp);
        else
          m_cpu.setReg16(SP, newSp);
        loadSegment(SS, newSs);
      } else {
        if (iretStack32)
          m_cpu.setReg32(ESP, sp + 6);
        else
          m_cpu.setReg16(SP, (sp + 6) & 0xFFFF);
      }
    }
    // Pop the matching HLE frame if this IRET consumes a frame that was
    // pushed by triggerInterrupt. Matches by physical address to distinguish:
    //  - Thunk IRETD (fake frame at different address) → no match → no pop
    //  - Thunk final IRET (original frame address) → match → pop
    // For forwarded interrupts, the 0F FF handler pops via
    // popHLEFrameForVector instead.
    {
        auto poppedFrame = m_cpu.popAndGetHLEFrameByPhysAddr(iretPhysAddr);
        bool popped = (poppedFrame.framePhysAddr != 0);
        LOG_CPU("IRET popHLEFrameByPhysAddr: addr=0x", std::hex, iretPhysAddr,
          " popped=", popped, " hleStackSize=", m_cpu.hleStackSize());

#if FADOR_ENABLE_DEBUG_DIAGNOSTICS
        // TEMP DIAG: log when HLE frames are deep
        if (m_cpu.hleStackSize() > 4) {
          uint16_t iretCS = m_cpu.getSegReg(CS);
          uint32_t iretEIP = m_cpu.getEIP();
          static int s_iretLog = 0;
          if (s_iretLog < 20) {
            ++s_iretLog;
            LOG_ERROR("HLE-IRET: popped=", popped,
                      " depth=", std::dec, m_cpu.hleStackSize(),
                      " iretPhysAddr=0x", std::hex, iretPhysAddr,
                      " CS:EIP=", iretCS, ":", iretEIP,
                      " SS:ESP=", m_cpu.getSegReg(SS), ":", m_cpu.getReg32(ESP),
                      " useIretd=", useIretd);
          }
        }
#endif
        // Fallback: if the physical-address match failed, check if the IRET
        // returned to a CS:EIP that matches a dpmiStackSwitch frame's saved
        // origCS:origEIP.  The DOS/4GW thunk rearranges its internal stack
        // during dispatch, so the IRET happens at a different stack address
        // than where we pushed the frame.  But the thunk's final IRET always
        // restores CS:EIP to the interrupted code — we detect that here.
        if (!popped) {
          uint16_t newCs = m_cpu.getSegReg(CS);
          uint32_t newEip = m_cpu.getEIP();
          // Check if we returned to origCS:origEIP exactly (final return)
          poppedFrame = m_cpu.popDpmiFrameByCSEIP(newCs, newEip);
          popped = (poppedFrame.framePhysAddr != 0);
          if (popped) {
            LOG_CPU("IRET dpmiStackSwitch matched by CS:EIP=0x",
                    std::hex, newCs, ":", newEip,
                    " vec=0x", (int)poppedFrame.vector);
          }
        }
        // Thunk → PM handler dispatch: the thunk's IRET went to origCS
        // but at a different EIP (the PM handler, e.g. I_KeyboardISR).
        // On real hardware the DPMI host would set SS:ESP to the app's
        // stack and push a return frame pointing to the interrupted code.
        // We do that here: fix SS:ESP, push a 32-bit IRET frame, and mark
        // the HLE frame as dispatched so the handler's IRET is intercepted.
        //
        // Guard: only dispatch when the IRET destination is a 32-bit LDT
        // code segment (the app's PM handler).  The thunk's internal IRETs
        // (to its own 16-bit CS=0x8F) and HLE chain calls (to GDT CS=0x08)
        // must NOT trigger this path — doing so would prematurely switch
        // the stack and skip the actual PM handler dispatch.
        if (!popped) {
          uint16_t newCs = m_cpu.getSegReg(CS);
          uint32_t newEip = m_cpu.getEIP();
          auto dpmiFrame = m_cpu.peekUndispatchedHwIrqFrame();
          if (dpmiFrame.framePhysAddr != 0 && dpmiFrame.origEIP != newEip) {
            // Verify the IRET destination is the PM handler (32-bit LDT
            // code segment), not the thunk itself or an HLE stub.
            bool isPMHandler = false;
            if (newCs & 0x04) { // LDT selector
              uint32_t tbl = m_cpu.getLDTR().base;
              uint32_t dLow = m_memory.lread32(tbl + (newCs & ~7));
              uint32_t dHigh = m_memory.lread32(tbl + (newCs & ~7) + 4);
              Descriptor d = decodeDescriptor(dLow, dHigh);
              isPMHandler = d.is32Bit && d.isPresent && !d.isSystem &&
                            (d.type & 0x08); // 32-bit present code segment
            }
            if (isPMHandler) {
            // Use the application's stack for the PM handler, not the
            // thunk's reflection stack.  When a HW IRQ fires inside a
            // thunk (nested reflection), dpmiFrame.origSS:origESP points
            // to the thunk's reflection stack (SS:0xAF).  Running the PM
            // handler on that same stack corrupts the thunk's data.  The
            // outermost dpmiStackSwitch frame holds the true app stack.
            uint16_t pmSS = dpmiFrame.origSS;
            uint32_t pmESP = dpmiFrame.origESP;
            auto *outerFrame = m_cpu.peekOutermostDpmiFrame();
            if (outerFrame && outerFrame->origSS != dpmiFrame.origSS) {
              // Nested: use the app's stack from the outermost frame
              pmSS = outerFrame->origSS;
              pmESP = outerFrame->origESP;
            }
            // Switch to the chosen stack and restore segment registers
            loadSegment(SS, pmSS);
            loadSegment(DS, dpmiFrame.origDS);
            loadSegment(ES, dpmiFrame.origES);
            uint32_t appEsp = pmESP;
            // Push a 32-bit IRET frame: EFLAGS, CS, EIP
            appEsp -= 4; m_memory.lwrite32(m_cpu.getSegBase(SS) + appEsp, dpmiFrame.origEFLAGS);
            appEsp -= 4; m_memory.lwrite32(m_cpu.getSegBase(SS) + appEsp, dpmiFrame.origCS);
            appEsp -= 4; m_memory.lwrite32(m_cpu.getSegBase(SS) + appEsp, dpmiFrame.origEIP);
            m_cpu.setReg32(ESP, appEsp);
            // Mark the frame so the PM handler's IRET is intercepted
            m_cpu.markDpmiFrameDispatched();
            LOG_CPU("DPMI thunk->PM: vec=0x", std::hex, (int)dpmiFrame.vector,
                    " handler=0x", newCs, ":", newEip,
                    " return=0x", dpmiFrame.origCS, ":", dpmiFrame.origEIP,
                    " SS:ESP=0x", pmSS, ":", appEsp);
            } // isPMHandler
          }
        }
        // DPMI host stack switch restore: if the interrupt dispatch used
        // a reflection stack, restore the caller's full original state.
        // The thunk's IRET may have used the wrong frame size (e.g. 16-bit
        // IRET on a 32-bit frame), corrupting CS:EIP, so we override with
        // the saved originals.
        if (popped && poppedFrame.dpmiStackSwitch) {
          loadSegment(CS, poppedFrame.origCS);
          m_cpu.setEIP(poppedFrame.origEIP);
          m_cpu.setEFLAGS(poppedFrame.origEFLAGS);
          loadSegment(SS, poppedFrame.origSS);
          m_cpu.setReg32(ESP, poppedFrame.origESP);
          loadSegment(DS, poppedFrame.origDS);
          loadSegment(ES, poppedFrame.origES);
          LOG_CPU("DPMI reflect restore: vec=0x", std::hex,
                  (int)poppedFrame.vector,
                  " CS:EIP=0x", poppedFrame.origCS,
                  ":", poppedFrame.origEIP,
                  " SS:ESP=0x", poppedFrame.origSS,
                  ":", poppedFrame.origESP);
        }
    }
    break;
  }

  // AL/AX/EAX Immediates (0x04 - 0x3D)
  case 0x04:
    m_cpu.setReg8(AL, static_cast<uint8_t>(aluOp(0, m_cpu.getReg8(AL), fetch8(), 8)));
    break;
  case 0x05:
    if (m_hasPrefix66)
      m_cpu.setReg32(EAX, aluOp(0, m_cpu.getReg32(EAX), fetch32(), 32));
    else
      m_cpu.setReg16(AX, static_cast<uint16_t>(aluOp(0, m_cpu.getReg16(AX), fetch16(), 16)));
    break;
  case 0x0C:
    m_cpu.setReg8(AL, static_cast<uint8_t>(aluOp(1, m_cpu.getReg8(AL), fetch8(), 8)));
    break;
  case 0x0D:
    if (m_hasPrefix66)
      m_cpu.setReg32(EAX, aluOp(1, m_cpu.getReg32(EAX), fetch32(), 32));
    else
      m_cpu.setReg16(AX, static_cast<uint16_t>(aluOp(1, m_cpu.getReg16(AX), fetch16(), 16)));
    break;
  case 0x14:
    m_cpu.setReg8(AL, static_cast<uint8_t>(aluOp(2, m_cpu.getReg8(AL), fetch8(), 8)));
    break;
  case 0x15:
    if (m_hasPrefix66)
      m_cpu.setReg32(EAX, aluOp(2, m_cpu.getReg32(EAX), fetch32(), 32));
    else
      m_cpu.setReg16(AX, static_cast<uint16_t>(aluOp(2, m_cpu.getReg16(AX), fetch16(), 16)));
    break;
  case 0x1C:
    m_cpu.setReg8(AL, static_cast<uint8_t>(aluOp(3, m_cpu.getReg8(AL), fetch8(), 8)));
    break;
  case 0x1D:
    if (m_hasPrefix66)
      m_cpu.setReg32(EAX, aluOp(3, m_cpu.getReg32(EAX), fetch32(), 32));
    else
      m_cpu.setReg16(AX, static_cast<uint16_t>(aluOp(3, m_cpu.getReg16(AX), fetch16(), 16)));
    break;
  case 0x24:
    m_cpu.setReg8(AL, static_cast<uint8_t>(aluOp(4, m_cpu.getReg8(AL), fetch8(), 8)));
    break;
  case 0x25:
    if (m_hasPrefix66)
      m_cpu.setReg32(EAX, aluOp(4, m_cpu.getReg32(EAX), fetch32(), 32));
    else
      m_cpu.setReg16(AX, static_cast<uint16_t>(aluOp(4, m_cpu.getReg16(AX), fetch16(), 16)));
    break;
  case 0x2C:
    m_cpu.setReg8(AL, static_cast<uint8_t>(aluOp(5, m_cpu.getReg8(AL), fetch8(), 8)));
    break;
  case 0x2D:
    if (m_hasPrefix66)
      m_cpu.setReg32(EAX, aluOp(5, m_cpu.getReg32(EAX), fetch32(), 32));
    else
      m_cpu.setReg16(AX, static_cast<uint16_t>(aluOp(5, m_cpu.getReg16(AX), fetch16(), 16)));
    break;
  case 0x34:
    m_cpu.setReg8(AL, static_cast<uint8_t>(aluOp(6, m_cpu.getReg8(AL), fetch8(), 8)));
    break;
  case 0x35:
    if (m_hasPrefix66)
      m_cpu.setReg32(EAX, aluOp(6, m_cpu.getReg32(EAX), fetch32(), 32));
    else
      m_cpu.setReg16(AX, static_cast<uint16_t>(aluOp(6, m_cpu.getReg16(AX), fetch16(), 16)));
    break;
  case 0x3C:
    static_cast<void>(aluOp(7, m_cpu.getReg8(AL), fetch8(), 8));
    break;
  case 0x3D:
    if (m_hasPrefix66)
      static_cast<void>(aluOp(7, m_cpu.getReg32(EAX), fetch32(), 32));
    else
      static_cast<void>(aluOp(7, m_cpu.getReg16(AX), fetch16(), 16));
    break;

  // BCD / ASCII adjust
  case 0x27: { // DAA
    uint8_t oldAL = m_cpu.getReg8(AL);
    uint8_t oldCF = (m_cpu.getEFLAGS() & FLAG_CARRY) ? 1 : 0;
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_CARRY);
    if ((oldAL & 0x0F) > 9 || (m_cpu.getEFLAGS() & FLAG_AUX)) {
      m_cpu.setReg8(AL, oldAL + 6);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_CARRY |
                      (oldCF ? FLAG_CARRY : 0));
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_AUX);
    } else {
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_AUX);
    }
    if (oldAL > 0x99 || oldCF) {
      m_cpu.setReg8(AL, m_cpu.getReg8(AL) + 0x60);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_CARRY);
    }
    break;
  }
  case 0x2F: { // DAS
    uint8_t oldAL = m_cpu.getReg8(AL);
    uint8_t oldCF = (m_cpu.getEFLAGS() & FLAG_CARRY) ? 1 : 0;
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_CARRY);
    if ((oldAL & 0x0F) > 9 || (m_cpu.getEFLAGS() & FLAG_AUX)) {
      m_cpu.setReg8(AL, oldAL - 6);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_CARRY |
                      (oldCF ? FLAG_CARRY : 0));
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_AUX);
    } else {
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_AUX);
    }
    if (oldAL > 0x99 || oldCF) {
      m_cpu.setReg8(AL, m_cpu.getReg8(AL) - 0x60);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_CARRY);
    }
    break;
  }
  case 0x37: { // AAA
    if ((m_cpu.getReg8(AL) & 0x0F) > 9 || (m_cpu.getEFLAGS() & FLAG_AUX)) {
      m_cpu.setReg16(AX, m_cpu.getReg16(AX) + 0x106);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_AUX | FLAG_CARRY);
    } else {
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~(FLAG_AUX | FLAG_CARRY));
    }
    m_cpu.setReg8(AL, m_cpu.getReg8(AL) & 0x0F);
    break;
  }
  case 0x3F: { // AAS
    if ((m_cpu.getReg8(AL) & 0x0F) > 9 || (m_cpu.getEFLAGS() & FLAG_AUX)) {
      m_cpu.setReg16(AX, m_cpu.getReg16(AX) - 6);
      m_cpu.setReg8(AH, m_cpu.getReg8(AH) - 1);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_AUX | FLAG_CARRY);
    } else {
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~(FLAG_AUX | FLAG_CARRY));
    }
    m_cpu.setReg8(AL, m_cpu.getReg8(AL) & 0x0F);
    break;
  }
  case 0xD4: { // AAM
    uint8_t base = fetch8();
    if (base == 0)
      triggerInterrupt(0); // Divide by zero
    else {
      m_cpu.setReg8(AH, m_cpu.getReg8(AL) / base);
      m_cpu.setReg8(AL, m_cpu.getReg8(AL) % base);
    }
    break;
  }
  case 0xD5: { // AAD
    uint8_t base = fetch8();
    m_cpu.setReg8(AL, m_cpu.getReg8(AH) * base + m_cpu.getReg8(AL));
    m_cpu.setReg8(AH, 0);
    break;
  }

  // Segment Push/Pop
  case 0x06:
    if (m_hasPrefix66)
      m_cpu.push32(m_cpu.getSegReg(ES));
    else
      m_cpu.push16(m_cpu.getSegReg(ES));
    break;
  case 0x07:
    if (m_hasPrefix66)
      loadSegment(ES, m_cpu.pop32() & 0xFFFF);
    else
      loadSegment(ES, m_cpu.pop16());
    break;
  case 0x0E:
    if (m_hasPrefix66) {
      m_cpu.push32(m_cpu.getSegReg(CS));
    } else
      m_cpu.push16(m_cpu.getSegReg(CS));
    break;
  case 0x16:
    if (m_hasPrefix66)
      m_cpu.push32(m_cpu.getSegReg(SS));
    else
      m_cpu.push16(m_cpu.getSegReg(SS));
    break;
  case 0x17:
    if (m_hasPrefix66)
      loadSegment(SS, m_cpu.pop32() & 0xFFFF);
    else
      loadSegment(SS, m_cpu.pop16());
    m_cpu.beginInterruptShadow();
    break;
  case 0x1E:
    if (m_hasPrefix66)
      m_cpu.push32(m_cpu.getSegReg(DS));
    else
      m_cpu.push16(m_cpu.getSegReg(DS));
    break;
  case 0x1F:
    if (m_hasPrefix66)
      loadSegment(DS, m_cpu.pop32() & 0xFFFF);
    else
      loadSegment(DS, m_cpu.pop16());
    break;

  case 0x9B: // FWAIT
    // #NM when the task switched with a coprocessor monitored (TS and MP).
    if ((m_cpu.getCR(0) & 0xAu) == 0xAu) {
      raiseException(7);
      break;
    }
    fpuWait();
    break;

  // PUSHF / POPF
  case 0x9C:
    // V86 with IOPL < 3: #GP to the monitor (VME: PUSHF shows VIF as IF).
    // PUSHFD stores VM and RF as 0.
    if ((m_cpu.getEFLAGSNonArith() & eflags::kVM) && v86FlagsTrap(false))
      break;
    if (m_hasPrefix66)
      m_cpu.push32(m_cpu.getEFLAGS() & ~(eflags::kVM | eflags::kRF));
    else
      m_cpu.push16(static_cast<uint16_t>(m_cpu.getEFLAGS()));
    break;
  case 0x9D: {
    if ((m_cpu.getEFLAGSNonArith() & eflags::kVM) && v86FlagsTrap(true))
      break;
    const uint32_t value = m_hasPrefix66 ? m_cpu.pop32() : m_cpu.pop16();
    // Reserved bits, VM and (per model) AC/ID are not loaded; RF is cleared.
    writeFlags(value & ~eflags::kRF, flagsWriteMask(false) | eflags::kRF,
               m_hasPrefix66);
    break;
  }

  // SAHF / LAHF
  case 0x9E: { // SAHF — Store AH into Flags (SF,ZF,AF,PF,CF)
    uint32_t flags = m_cpu.getEFLAGS();
    uint8_t ah = m_cpu.getReg8(AH);
    // Only SF,ZF,AF,PF,CF are affected (bits 7,6,4,2,0)
    constexpr uint32_t mask = 0xD5;               // 1101 0101
    flags = (flags & ~mask) | (ah & mask) | 0x02; // bit 1 always set
    m_cpu.setEFLAGS(flags);
    break;
  }
  case 0x9F: { // LAHF — Load AH from Flags (SF,ZF,AF,PF,CF)
    m_cpu.setReg8(AH, static_cast<uint8_t>(m_cpu.getEFLAGS() & 0xFF));
    break;
  }

  // Std Alu r/m block (0x00 - 0x3B pattern matching extracted to aluOp)
  case 0x00:
  case 0x08:
  case 0x10:
  case 0x18:
  case 0x20:
  case 0x28:
  case 0x30:
  case 0x38: {
    uint8_t op = (opcode >> 3) & 0x07;
    ModRM modrm = decodeModRM(fetch8());
    uint8_t res = static_cast<uint8_t>(aluOp(op, readModRM8(modrm), m_cpu.getReg8(modrm.reg), 8));
    if (op != 7)
      writeModRM8(modrm, res);
    break;
  }
  case 0x01:
  case 0x09:
  case 0x11:
  case 0x19:
  case 0x21:
  case 0x29:
  case 0x31:
  case 0x39: {
    uint8_t op = (opcode >> 3) & 0x07;
    ModRM modrm = decodeModRM(fetch8());
    if (m_hasPrefix66) {
      uint32_t res =
          static_cast<uint32_t>(aluOp(op, readModRM32(modrm), m_cpu.getReg32(modrm.reg), 32));
      if (op != 7)
        writeModRM32(modrm, res);
    } else {
      uint16_t res =
          static_cast<uint16_t>(aluOp(op, readModRM16(modrm), m_cpu.getReg16(modrm.reg), 16));
      if (op != 7)
        writeModRM16(modrm, res);
    }
    break;
  }
  case 0x02:
  case 0x0A:
  case 0x12:
  case 0x1A:
  case 0x22:
  case 0x2A:
  case 0x32:
  case 0x3A: {
    uint8_t op = (opcode >> 3) & 0x07;
    ModRM modrm = decodeModRM(fetch8());
    uint8_t res = static_cast<uint8_t>(aluOp(op, m_cpu.getReg8(modrm.reg), readModRM8(modrm), 8));
    if (op != 7)
      m_cpu.setReg8(modrm.reg, res);
    break;
  }
  case 0x03:
  case 0x0B:
  case 0x13:
  case 0x1B:
  case 0x23:
  case 0x2B:
  case 0x33:
  case 0x3B: {
    uint8_t op = (opcode >> 3) & 0x07;
    ModRM modrm = decodeModRM(fetch8());
    if (m_hasPrefix66) {
      uint32_t res =
          static_cast<uint32_t>(aluOp(op, m_cpu.getReg32(modrm.reg), readModRM32(modrm), 32));
      if (op != 7)
        m_cpu.setReg32(modrm.reg, res);
    } else {
      uint16_t res =
          static_cast<uint16_t>(aluOp(op, m_cpu.getReg16(modrm.reg), readModRM16(modrm), 16));
      if (op != 7)
        m_cpu.setReg16(modrm.reg, res);
    }
    break;
  }

  // INC / DEC Reg
  case 0x40:
  case 0x41:
  case 0x42:
  case 0x43:
  case 0x44:
  case 0x45:
  case 0x46:
  case 0x47: {
    uint8_t reg = opcode & 0x07;
    if (m_hasPrefix66)
      m_cpu.setReg32(reg, incOp(m_cpu.getReg32(reg), 32));
    else
      m_cpu.setReg16(reg, static_cast<uint16_t>(incOp(m_cpu.getReg16(reg), 16)));
    break;
  }
  case 0x48:
  case 0x49:
  case 0x4A:
  case 0x4B:
  case 0x4C:
  case 0x4D:
  case 0x4E:
  case 0x4F: {
    uint8_t reg = opcode & 0x07;
    if (m_hasPrefix66)
      m_cpu.setReg32(reg, decOp(m_cpu.getReg32(reg), 32));
    else
      m_cpu.setReg16(reg, static_cast<uint16_t>(decOp(m_cpu.getReg16(reg), 16)));
    break;
  }

  // PUSH / POP Reg
  case 0x50:
  case 0x51:
  case 0x52:
  case 0x53:
  case 0x54:
  case 0x55:
  case 0x56:
  case 0x57: {
    uint8_t reg = opcode & 0x07;
    if (m_hasPrefix66)
      m_cpu.push32(m_cpu.getReg32(reg));
    else
      m_cpu.push16(m_cpu.getReg16(reg));
    break;
  }
  case 0x58:
  case 0x59:
  case 0x5A:
  case 0x5B:
  case 0x5C:
  case 0x5D:
  case 0x5E:
  case 0x5F: {
    uint8_t reg = opcode & 0x07;
    if (m_hasPrefix66)
      m_cpu.setReg32(reg, m_cpu.pop32());
    else
      m_cpu.setReg16(reg, m_cpu.pop16());
    break;
  }

  case 0x60: { // PUSHA / PUSHAD
    if (m_hasPrefix66) {
      uint32_t valESP = m_cpu.getReg32(ESP);
      m_cpu.push32(m_cpu.getReg32(EAX));
      m_cpu.push32(m_cpu.getReg32(ECX));
      m_cpu.push32(m_cpu.getReg32(EDX));
      m_cpu.push32(m_cpu.getReg32(EBX));
      m_cpu.push32(valESP);
      m_cpu.push32(m_cpu.getReg32(EBP));
      m_cpu.push32(m_cpu.getReg32(ESI));
      m_cpu.push32(m_cpu.getReg32(EDI));
    } else {
      uint16_t valSP = m_cpu.getReg16(SP);
      m_cpu.push16(m_cpu.getReg16(AX));
      m_cpu.push16(m_cpu.getReg16(CX));
      m_cpu.push16(m_cpu.getReg16(DX));
      m_cpu.push16(m_cpu.getReg16(BX));
      m_cpu.push16(valSP);
      m_cpu.push16(m_cpu.getReg16(BP));
      m_cpu.push16(m_cpu.getReg16(SI));
      m_cpu.push16(m_cpu.getReg16(DI));
    }
    break;
  }
  case 0x61: { // POPA / POPAD
    if (m_hasPrefix66) {
      m_cpu.setReg32(EDI, m_cpu.pop32());
      m_cpu.setReg32(ESI, m_cpu.pop32());
      m_cpu.setReg32(EBP, m_cpu.pop32());
      m_cpu.pop32(); // Skip ESP
      m_cpu.setReg32(EBX, m_cpu.pop32());
      m_cpu.setReg32(EDX, m_cpu.pop32());
      m_cpu.setReg32(ECX, m_cpu.pop32());
      m_cpu.setReg32(EAX, m_cpu.pop32());
    } else {
      m_cpu.setReg16(DI, m_cpu.pop16());
      m_cpu.setReg16(SI, m_cpu.pop16());
      m_cpu.setReg16(BP, m_cpu.pop16());
      m_cpu.pop16(); // Skip SP
      m_cpu.setReg16(BX, m_cpu.pop16());
      m_cpu.setReg16(DX, m_cpu.pop16());
      m_cpu.setReg16(CX, m_cpu.pop16());
      m_cpu.setReg16(AX, m_cpu.pop16());
    }
    break;
  }
  case 0x63: { // ARPL r/m16, r16
    ModRM modrm = decodeModRM(fetch8());
    if ((m_cpu.getEFLAGSNonArith() & eflags::kVM) && m_cpu.nativeProtection()) {
      raiseException(6); // not recognised in virtual-8086 mode
      break;
    }
    uint16_t src = m_cpu.getReg16(modrm.reg);
    uint16_t dest = readModRM16(modrm);
    if ((dest & 3) < (src & 3)) {
      dest = (dest & ~3) | (src & 3);
      writeModRM16(modrm, dest);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_ZERO);
    } else {
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_ZERO);
    }
    break;
  }

  case 0x69: { // IMUL r, r/m, imm16/32
    ModRM modrm = decodeModRM(fetch8());
    if (m_hasPrefix66) {
      int32_t src1 = (int32_t)readModRM32(modrm);
      int32_t src2 = (int32_t)fetch32();
      int64_t result = (int64_t)src1 * src2;
      m_cpu.setReg32(modrm.reg, (uint32_t)result);
      // CF/OF are set if result doesn't fit in 32 bits
      uint32_t flags = m_cpu.getEFLAGS();
      if (result < -2147483648LL || result > 2147483647LL)
        flags |= (FLAG_CARRY | FLAG_OVERFLOW);
      else
        flags &= ~(FLAG_CARRY | FLAG_OVERFLOW);
      m_cpu.setEFLAGS(flags);
    } else {
      int16_t src1 = (int16_t)readModRM16(modrm);
      int16_t src2 = (int16_t)fetch16();
      int32_t result = (int32_t)src1 * src2;
      m_cpu.setReg16(modrm.reg, (uint16_t)result);
      uint32_t flags = m_cpu.getEFLAGS();
      if (result < -32768 || result > 32767)
        flags |= (FLAG_CARRY | FLAG_OVERFLOW);
      else
        flags &= ~(FLAG_CARRY | FLAG_OVERFLOW);
      m_cpu.setEFLAGS(flags);
    }
    break;
  }
  case 0x6B: { // IMUL r, r/m, imm8
    ModRM modrm = decodeModRM(fetch8());
    if (m_hasPrefix66) {
      int32_t src1 = (int32_t)readModRM32(modrm);
      int32_t src2 = (int32_t)(int8_t)fetch8();
      int64_t result = (int64_t)src1 * src2;
      m_cpu.setReg32(modrm.reg, (uint32_t)result);
      uint32_t flags = m_cpu.getEFLAGS();
      if (result < -2147483648LL || result > 2147483647LL)
        flags |= (FLAG_CARRY | FLAG_OVERFLOW);
      else
        flags &= ~(FLAG_CARRY | FLAG_OVERFLOW);
      m_cpu.setEFLAGS(flags);
    } else {
      int16_t src1 = (int16_t)readModRM16(modrm);
      int16_t src2 = (int16_t)(int8_t)fetch8();
      int32_t result = (int32_t)src1 * src2;
      m_cpu.setReg16(modrm.reg, (uint16_t)result);
      uint32_t flags = m_cpu.getEFLAGS();
      if (result < -32768 || result > 32767)
        flags |= (FLAG_CARRY | FLAG_OVERFLOW);
      else
        flags &= ~(FLAG_CARRY | FLAG_OVERFLOW);
      m_cpu.setEFLAGS(flags);
    }
    break;
  }

  case 0x62:
    decodeModRM(fetch8());
    LOG_CPU("BOUND - stubbed");
    break;

  case 0x68: { // PUSH imm16/32
    if (m_hasPrefix66)
      m_cpu.push32(fetch32());
    else
      m_cpu.push16(fetch16());
    break;
  }
  case 0x6A: { // PUSH imm8 (sign-extended to operand size)
    int8_t imm8 = static_cast<int8_t>(fetch8());
    if (m_hasPrefix66)
      m_cpu.push32(static_cast<uint32_t>(static_cast<int32_t>(imm8)));
    else
      m_cpu.push16(static_cast<uint16_t>(static_cast<int16_t>(imm8)));
    break;
  }
  case 0x6C:   // INSB
  case 0x6D: { // INSW / INSD
    const uint32_t size = opcode == 0x6C ? 1 : (m_hasPrefix66 ? 4 : 2);
    const uint16_t port = m_cpu.getReg16(DX);
    if (!checkIOPermission(port, size))
      break;
    const uint32_t di = m_hasPrefix67 ? m_cpu.getReg32(EDI) : m_cpu.getReg16(DI);
    const uint32_t addr = m_segBase[ES] + di;
    if (size == 1)
      m_memory.lwrite8(addr, m_iobus.read8(port));
    else if (size == 2)
      m_memory.lwrite16(addr, m_iobus.read16(port));
    else
      m_memory.lwrite32(addr, m_iobus.read32(port));
    const uint32_t next = m_cpu.directionFlag() ? di - size : di + size;
    if (m_hasPrefix67)
      m_cpu.setReg32(EDI, next);
    else
      m_cpu.setReg16(DI, static_cast<uint16_t>(next));
    break;
  }
  case 0x6E:   // OUTSB
  case 0x6F: { // OUTSW / OUTSD
    const uint32_t size = opcode == 0x6E ? 1 : (m_hasPrefix66 ? 4 : 2);
    const uint16_t port = m_cpu.getReg16(DX);
    if (!checkIOPermission(port, size))
      break;
    const uint8_t seg = (m_segmentOverride != 0xFF) ? m_segmentOverride : DS;
    const uint32_t si = m_hasPrefix67 ? m_cpu.getReg32(ESI) : m_cpu.getReg16(SI);
    const uint32_t addr = m_segBase[seg] + si;
    if (size == 1)
      m_iobus.write8(port, m_memory.lread8(addr));
    else if (size == 2)
      m_iobus.write16(port, m_memory.lread16(addr));
    else
      m_iobus.write32(port, m_memory.lread32(addr));
    const uint32_t next = m_cpu.directionFlag() ? si - size : si + size;
    if (m_hasPrefix67)
      m_cpu.setReg32(ESI, next);
    else
      m_cpu.setReg16(SI, static_cast<uint16_t>(next));
    break;
  }

  // Short Jumps
  case 0x70:
  case 0x71:
  case 0x72:
  case 0x73:
  case 0x74:
  case 0x75:
  case 0x76:
  case 0x77:
  case 0x78:
  case 0x79:
  case 0x7A:
  case 0x7B:
  case 0x7C:
  case 0x7D:
  case 0x7E:
  case 0x7F: {
    int8_t disp = static_cast<int8_t>(fetch8());
    if (checkCondition(opcode))
      m_cpu.setEIP(m_cpu.getEIP() + disp);
    break;
  }

  // TEST
  case 0x84: { // TEST r/m8, r8
    ModRM modrm = decodeModRM(fetch8());
    aluOp(4, readModRM8(modrm), m_cpu.getReg8(modrm.reg), 8);
    break;
  }
  case 0x85: { // TEST r/m16/32, r16/32
    ModRM modrm = decodeModRM(fetch8());
    if (m_hasPrefix66)
      aluOp(4, readModRM32(modrm), m_cpu.getReg32(modrm.reg), 32);
    else
      aluOp(4, readModRM16(modrm), m_cpu.getReg16(modrm.reg), 16);
    break;
  }
  case 0xA8:
    aluOp(4, m_cpu.getReg8(AL), fetch8(), 8);
    break;   // TEST AL, imm8
  case 0xA9: // TEST AX/EAX, imm16/32
    if (m_hasPrefix66)
      aluOp(4, m_cpu.getReg32(EAX), fetch32(), 32);
    else
      aluOp(4, m_cpu.getReg16(AX), fetch16(), 16);
    break;

  // MOV
  case 0x88: {
    ModRM m = decodeModRM(fetch8());
    writeModRM8(m, m_cpu.getReg8(m.reg));
    break;
  }
  case 0x89: {
    ModRM m = decodeModRM(fetch8());
    if (m_hasPrefix66) {
      uint32_t val = m_cpu.getReg32(m.reg);
      writeModRM32(m, val);
    } else {
      uint16_t val = m_cpu.getReg16(m.reg);
      writeModRM16(m, val);
    }
    break;
  }
  case 0x8A: {
    ModRM m = decodeModRM(fetch8());
    m_cpu.setReg8(m.reg, readModRM8(m));
    break;
  }
  case 0x8B: {
    ModRM m = decodeModRM(fetch8());
    if (m_hasPrefix66) {
      uint32_t val = readModRM32(m);
      m_cpu.setReg32(m.reg, val);
    } else {
      uint16_t val = readModRM16(m);
      m_cpu.setReg16(m.reg, val);
    }
    break;
  }
  case 0x8C: {
    ModRM m = decodeModRM(fetch8());
    if (m.reg > 5) { // no segment registers 6 and 7: #UD
      m_cpu.setEIP(m_instrStartEIP);
      triggerInterrupt(6);
      break;
    }
    writeModRM16(m, static_cast<uint16_t>(m_cpu.getSegReg(static_cast<SegRegIndex>(m.reg))));
    break;
  }

  case 0x8D: { // LEA
    ModRM modrm = decodeModRM(fetch8());
    m_hasPrefix67 ? getEffectiveAddress32(modrm) : getEffectiveAddress16(modrm);
    if (m_hasPrefix66)
      m_cpu.setReg32(modrm.reg,
                     m_currentOffset); // Use isolated offset, not EA!
    else
      m_cpu.setReg16(modrm.reg, static_cast<uint16_t>(m_currentOffset));
    break;
  }
  case 0x8E: {
    ModRM m = decodeModRM(fetch8());
    if (m.reg > 5) { // no segment registers 6 and 7: #UD
      m_cpu.setEIP(m_instrStartEIP);
      triggerInterrupt(6);
      break;
    }
    uint16_t segVal = readModRM16(m);
    auto segIdx = static_cast<SegRegIndex>(m.reg);
    loadSegment(segIdx, segVal);
    if (segIdx == SS)
      m_cpu.beginInterruptShadow();
    break;
  }
  case 0x98: { // CBW / CWDE
    if (m_hasPrefix66) {
      m_cpu.setReg32(EAX, (uint32_t)(int16_t)m_cpu.getReg16(AX));
    } else {
      m_cpu.setReg16(AX, (uint16_t)(int8_t)m_cpu.getReg8(AL));
    }
    break;
  }
  case 0x99: { // CWD / CDQ
    if (m_hasPrefix66) {
      int32_t eax = (int32_t)m_cpu.getReg32(EAX);
      m_cpu.setReg32(EDX, eax < 0 ? 0xFFFFFFFF : 0);
    } else {
      int16_t ax = (int16_t)m_cpu.getReg16(AX);
      m_cpu.setReg16(DX, ax < 0 ? 0xFFFF : 0);
    }
    break;
  }

  case 0xC8: { // ENTER
    uint16_t size = fetch16();
    uint8_t level = static_cast<uint8_t>(fetch8() & 0x1F);

    if (m_hasPrefix66) {
      uint32_t frameTemp = m_cpu.getReg32(ESP);
      m_cpu.push32(m_cpu.getReg32(EBP));
      uint32_t framePtr = m_cpu.getReg32(ESP);

      if (level > 0) {
        uint32_t ebp = m_cpu.getReg32(EBP);
        for (uint8_t i = 1; i < level; ++i) {
          ebp -= 4;
          m_cpu.push32(m_memory.lread32(m_segBase[SS] + ebp));
        }
        m_cpu.push32(frameTemp);
      }

      m_cpu.setReg32(EBP, framePtr);
      m_cpu.setReg32(ESP, m_cpu.getReg32(ESP) - size);
    } else {
      uint16_t frameTemp = m_cpu.getReg16(SP);
      m_cpu.push16(m_cpu.getReg16(BP));
      uint16_t framePtr = m_cpu.getReg16(SP);

      if (level > 0) {
        uint16_t bp = m_cpu.getReg16(BP);
        for (uint8_t i = 1; i < level; ++i) {
          bp = static_cast<uint16_t>(bp - 2);
          m_cpu.push16(m_memory.lread16(m_segBase[SS] + bp));
        }
        m_cpu.push16(frameTemp);
      }

      m_cpu.setReg16(BP, framePtr);
      m_cpu.setReg16(SP, static_cast<uint16_t>(m_cpu.getReg16(SP) - size));
    }
    break;
  }
  case 0xc9: { // LEAVE
    if (m_hasPrefix66) {
      m_cpu.setReg32(ESP, m_cpu.getReg32(EBP));
      m_cpu.setReg32(EBP, m_cpu.pop32());
    } else {
      m_cpu.setReg16(SP, m_cpu.getReg16(BP));
      m_cpu.setReg16(BP, m_cpu.pop16());
    }
    break;
  }

  case 0xC4: { // LES
    ModRM modrm = decodeModRM(fetch8());
    uint32_t ea = m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                : getEffectiveAddress16(modrm);
    if (m_hasPrefix66) {
      m_cpu.setReg32(modrm.reg, m_memory.lread32(ea));
      loadSegment(ES, static_cast<uint16_t>(m_memory.lread16(ea + 4)));
    } else {
      m_cpu.setReg16(modrm.reg, m_memory.lread16(ea));
      loadSegment(ES, m_memory.lread16(ea + 2));
    }
    break;
  }
  case 0xC5: { // LDS
    ModRM modrm = decodeModRM(fetch8());
    uint32_t ea = m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                : getEffectiveAddress16(modrm);
    if (m_hasPrefix66) {
      m_cpu.setReg32(modrm.reg, m_memory.lread32(ea));
      loadSegment(DS, static_cast<uint16_t>(m_memory.lread16(ea + 4)));
    } else {
      m_cpu.setReg16(modrm.reg, m_memory.lread16(ea));
      loadSegment(DS, m_memory.lread16(ea + 2));
    }
    break;
  }
  case 0x8F: { // POP r/m
    ModRM modrm = decodeModRM(fetch8());
    if (m_hasPrefix66)
      writeModRM32(modrm, m_cpu.pop32());
    else
      writeModRM16(modrm, m_cpu.pop16());
    break;
  }

  case 0xC6: { // MOV r/m8, imm8
    ModRM modrm = decodeModRM(fetch8());
    // Resolve EA before fetching immediate so displacement is consumed first
    if (modrm.mod != 3) {
      if (m_hasPrefix67)
        getEffectiveAddress32(modrm);
      else
        getEffectiveAddress16(modrm);
    }
    writeModRM8(modrm, fetch8());
    break;
  }

  case 0xC7: { // MOV r/m, imm
    ModRM modrm = decodeModRM(fetch8());
    // Resolve EA before fetching immediate so displacement is consumed first
    if (modrm.mod != 3) {
      if (m_hasPrefix67)
        getEffectiveAddress32(modrm);
      else
        getEffectiveAddress16(modrm);
    }
    if (m_hasPrefix66)
      writeModRM32(modrm, fetch32());
    else
      writeModRM16(modrm, fetch16());
    break;
  }

  // Group 1: 0x80 - 0x83
  case 0x80:
  case 0x81:
  case 0x82:
  case 0x83: {
    ModRM modrm = decodeModRM(fetch8());
    uint32_t val1 = 0, val2 = 0;
    bool is8 = (opcode == 0x80 || opcode == 0x82);
    bool signExt = (opcode == 0x83);

    if (is8) {
      val1 = readModRM8(modrm);
      val2 = fetch8();
    } else if (signExt) {
      if (m_hasPrefix66) {
        val1 = readModRM32(modrm);
        val2 = static_cast<uint32_t>(static_cast<int32_t>(static_cast<int8_t>(fetch8())));
      } else {
        val1 = readModRM16(modrm);
        val2 = static_cast<uint32_t>(static_cast<int16_t>(static_cast<int8_t>(fetch8())));
      }
    } else {
      if (m_hasPrefix66) {
        val1 = readModRM32(modrm);
        val2 = fetch32();
      } else {
        val1 = readModRM16(modrm);
        val2 = fetch16();
      }
    }

    uint32_t res =
        aluOp(modrm.reg, val1, val2, is8 ? 8 : (m_hasPrefix66 ? 32 : 16));
    if (modrm.reg != 7) { // Only write if not CMP
      if (is8)
        writeModRM8(modrm, static_cast<uint8_t>(res));
      else if (m_hasPrefix66)
        writeModRM32(modrm, res);
      else
        writeModRM16(modrm, static_cast<uint16_t>(res));
    }
    break;
  }

  // Group 3: 0xF6, 0xF7
  case 0xF6:
  case 0xF7: {
    ModRM modrm = decodeModRM(fetch8());
    if (modrm.reg >= 4) // MUL/IMUL/DIV/IDIV cost more than TEST/NOT/NEG
      m_cpu.addGuestCycles(modrm.reg >= 6 ? m_cpu.divExtraCycles()
                                          : m_cpu.mulExtraCycles());
    if (opcode == 0xF6) {
      uint8_t rmVal = readModRM8(modrm);
      switch (modrm.reg) {
      case 0:
      case 1:
        aluOp(4, rmVal, fetch8(), 8);
        break; // TEST
      case 2:
        writeModRM8(modrm, ~rmVal);
        break; // NOT
      case 3:
        writeModRM8(modrm, static_cast<uint8_t>(aluOp(5, 0, rmVal, 8)));
        break;  // NEG
      case 4: { // MUL
        uint16_t res = static_cast<uint16_t>(m_cpu.getReg8(AL)) * rmVal;
        m_cpu.setReg16(AX, res);
        setMulOverflow((res >> 8) != 0);
        break;
      }
      case 5: { // IMUL
        int16_t res =
            static_cast<int16_t>(static_cast<int8_t>(m_cpu.getReg8(AL))) *
            static_cast<int8_t>(rmVal);
        m_cpu.setReg16(AX, static_cast<uint16_t>(res));
        setMulOverflow(res != static_cast<int8_t>(res));
        break;
      }
      case 6: { // DIV
        if (rmVal == 0)
          triggerInterrupt(0);
        else {
          uint16_t ax = m_cpu.getReg16(AX);
          uint16_t quotient = ax / rmVal;
          if (quotient > 0xFF) {
            triggerInterrupt(0);
            break;
          }
          m_cpu.setReg8(AL, static_cast<uint8_t>(quotient));
          m_cpu.setReg8(AH, static_cast<uint8_t>(ax % rmVal));
        }
        break;
      }
      case 7: { // IDIV
        if (rmVal == 0)
          triggerInterrupt(0);
        else {
          int16_t ax = static_cast<int16_t>(m_cpu.getReg16(AX));
          int8_t div = static_cast<int8_t>(rmVal);
          int16_t quotient = ax / div;
          if (quotient > 127 || quotient < -128) {
            triggerInterrupt(0);
            break;
          }
          m_cpu.setReg8(AL, static_cast<uint8_t>(quotient));
          m_cpu.setReg8(AH, static_cast<uint8_t>(ax % div));
        }
        break;
      }
      }
    } else {
      if (m_hasPrefix66) {
        uint32_t rmVal = readModRM32(modrm);
        switch (modrm.reg) {
        case 0:
        case 1:
          aluOp(4, rmVal, fetch32(), 32);
          break; // TEST
        case 2:
          writeModRM32(modrm, ~rmVal);
          break; // NOT
        case 3:
          writeModRM32(modrm, aluOp(5, 0, rmVal, 32));
          break;  // NEG
        case 4: { // MUL
          uint64_t res = static_cast<uint64_t>(m_cpu.getReg32(EAX)) * rmVal;
          m_cpu.setReg32(EAX, static_cast<uint32_t>(res));
          m_cpu.setReg32(EDX, static_cast<uint32_t>(res >> 32));
          setMulOverflow((res >> 32) != 0);
          break;
        }
        case 5: { // IMUL
          int64_t res =
              static_cast<int64_t>(static_cast<int32_t>(m_cpu.getReg32(EAX))) *
              static_cast<int32_t>(rmVal);
          m_cpu.setReg32(EAX, static_cast<uint32_t>(res));
          m_cpu.setReg32(EDX, static_cast<uint32_t>(res >> 32));
          setMulOverflow(res != static_cast<int32_t>(res));
          break;
        }
        case 6: { // DIV
          if (rmVal == 0)
            triggerInterrupt(0);
          else {
            uint64_t edxeax =
                (static_cast<uint64_t>(m_cpu.getReg32(EDX)) << 32) |
                m_cpu.getReg32(EAX);
            uint64_t quotient = edxeax / rmVal;
            if (quotient > 0xFFFFFFFFULL) {
              triggerInterrupt(0);
              break;
            }
            m_cpu.setReg32(EAX, static_cast<uint32_t>(quotient));
            m_cpu.setReg32(EDX, static_cast<uint32_t>(edxeax % rmVal));
          }
          break;
        }
        case 7: { // IDIV
          if (rmVal == 0)
            triggerInterrupt(0);
          else {
            int64_t edxeax = (static_cast<int64_t>(m_cpu.getReg32(EDX)) << 32) |
                             m_cpu.getReg32(EAX);
            int32_t divisor = static_cast<int32_t>(rmVal);
            int64_t quotient = edxeax / divisor;
            if (quotient > INT32_MAX || quotient < INT32_MIN) {
              triggerInterrupt(0);
              break;
            }
            m_cpu.setReg32(EAX, static_cast<uint32_t>(quotient));
            m_cpu.setReg32(EDX, static_cast<uint32_t>(edxeax % divisor));
          }
          break;
        }
        default:
          LOG_WARN("Group 3 r32 reg ", (int)modrm.reg,
                   " not fully implemented");
          break;
        }
      } else {
        uint16_t rmVal = readModRM16(modrm);
        switch (modrm.reg) {
        case 0:
        case 1:
          aluOp(4, rmVal, fetch16(), 16);
          break; // TEST
        case 2:
          writeModRM16(modrm, ~rmVal);
          break; // NOT
        case 3:
          writeModRM16(modrm, static_cast<uint16_t>(aluOp(5, 0, rmVal, 16)));
          break;  // NEG
        case 4: { // MUL
          uint32_t res = static_cast<uint32_t>(m_cpu.getReg16(AX)) * rmVal;
          m_cpu.setReg16(AX, static_cast<uint16_t>(res));
          m_cpu.setReg16(DX, static_cast<uint16_t>(res >> 16));
          setMulOverflow((res >> 16) != 0);
          break;
        }
        case 5: { // IMUL
          int32_t res =
              static_cast<int32_t>(static_cast<int16_t>(m_cpu.getReg16(AX))) *
              static_cast<int16_t>(rmVal);
          m_cpu.setReg16(AX, static_cast<uint16_t>(res));
          m_cpu.setReg16(DX, static_cast<uint16_t>(res >> 16));
          setMulOverflow(res != static_cast<int16_t>(res));
          break;
        }
        case 6: { // DIV
          if (rmVal == 0)
            triggerInterrupt(0);
          else {
            uint32_t dxax = (static_cast<uint32_t>(m_cpu.getReg16(DX)) << 16) |
                            m_cpu.getReg16(AX);
            uint32_t quotient = dxax / rmVal;
            if (quotient > 0xFFFF) {
              triggerInterrupt(0);
              break;
            }
            m_cpu.setReg16(AX, static_cast<uint16_t>(quotient));
            m_cpu.setReg16(DX, static_cast<uint16_t>(dxax % rmVal));
          }
          break;
        }
        case 7: { // IDIV
          if (rmVal == 0)
            triggerInterrupt(0);
          else {
            int32_t dxax = (static_cast<int32_t>(m_cpu.getReg16(DX)) << 16) |
                           m_cpu.getReg16(AX);
            int16_t divisor = static_cast<int16_t>(rmVal);
            int32_t quotient = dxax / divisor;
            if (quotient > 32767 || quotient < -32768) {
              triggerInterrupt(0);
              break;
            }
            m_cpu.setReg16(AX, static_cast<uint16_t>(quotient));
            m_cpu.setReg16(DX, static_cast<uint16_t>(dxax % divisor));
          }
          break;
        }
        default:
          LOG_WARN("Group 3 r16 reg ", (int)modrm.reg,
                   " not fully implemented");
          break;
        }
      }
    }
    break;
  }

  // LOOPs
  case 0xE0:
  case 0xE1:
  case 0xE2:
  case 0xE3: {
    int8_t disp = static_cast<int8_t>(fetch8());
    uint32_t count = m_hasPrefix67 ? m_cpu.getReg32(ECX) : m_cpu.getReg16(CX);
    bool jump = false;
    if (opcode == 0xE3) { // JCXZ
      jump = (count == 0);
    } else {
      count--;
      if (m_hasPrefix67)
        m_cpu.setReg32(ECX, count);
      else
        m_cpu.setReg16(CX, static_cast<uint16_t>(count));

      if (opcode == 0xE2)
        jump = (count != 0); // LOOP
      else if (opcode == 0xE1)
        jump = (count != 0 && m_cpu.zeroFlag()); // LOOPE
      else if (opcode == 0xE0)
        jump = (count != 0 && !m_cpu.zeroFlag()); // LOOPNE
    }
    if (jump)
      m_cpu.setEIP(m_cpu.getEIP() + disp);
    break;
  }

  case 0xA0:   // MOV AL, [imm]
  case 0xA1:   // MOV AX/EAX, [imm16/32]
  case 0xA2:   // MOV [imm], AL
  case 0xA3: { // MOV [imm], AX/EAX
    uint8_t moffsSeg = (m_segmentOverride != 0xFF) ? m_segmentOverride : DS;
    uint32_t moffsAddr =
        m_segBase[moffsSeg] + (m_hasPrefix67 ? fetch32() : fetch16());
    if (opcode == 0xA0)
      m_cpu.setReg8(AL, m_memory.lread8(moffsAddr));
    else if (opcode == 0xA1) {
      if (m_hasPrefix66)
        m_cpu.setReg32(EAX, m_memory.lread32(moffsAddr));
      else
        m_cpu.setReg16(AX, m_memory.lread16(moffsAddr));
    } else if (opcode == 0xA2)
      m_memory.lwrite8(moffsAddr, m_cpu.getReg8(AL));
    else {
      if (m_hasPrefix66)
        m_memory.lwrite32(moffsAddr, m_cpu.getReg32(EAX));
      else
        m_memory.lwrite16(moffsAddr, m_cpu.getReg16(AX));
    }
    break;
  }

  case 0xD7: { // XLAT
    uint8_t xlatSeg = (m_segmentOverride != 0xFF) ? m_segmentOverride : DS;
    uint32_t addr = m_segBase[xlatSeg] + m_cpu.getReg16(BX) + m_cpu.getReg8(AL);
    m_cpu.setReg8(AL, m_memory.lread8(addr));
    break;
  }
  case 0xD8:
  case 0xD9:
  case 0xDA:
  case 0xDB:
  case 0xDC:
  case 0xDD:
  case 0xDE:
  case 0xDF:
    // FCMOVcc (DA/DB C0-DF) and F(U)COMI(P) (DB/DF E8-F7) are P6
    // instructions.
    if ((opcode == 0xDA || opcode == 0xDB || opcode == 0xDF) &&
        !m_cpu.hasFeature(feature::kCmov)) {
      const uint8_t modrm = m_memory.lread8(m_segBase[CS] + m_cpu.getEIP());
      const bool fcmov = opcode != 0xDF && modrm >= 0xC0 && modrm <= 0xDF;
      const bool fcomi = opcode != 0xDA && modrm >= 0xE8 && modrm <= 0xF7;
      if (fcmov || fcomi) {
        raiseException(6);
        break;
      }
    }
    executeFPUOpcode(opcode);
    break;
  case 0xA4: { // MOVSB
    LOG_CPU("MOVSB");
    uint8_t srcSeg = (m_segmentOverride != 0xFF) ? m_segmentOverride : DS;
    uint32_t srcOff = m_hasPrefix67 ? m_cpu.getReg32(ESI) : m_cpu.getReg16(SI);
    uint32_t dstOff = m_hasPrefix67 ? m_cpu.getReg32(EDI) : m_cpu.getReg16(DI);
    uint32_t srcPhys = m_segBase[srcSeg] + srcOff;
    uint32_t dstPhys = m_segBase[ES] + dstOff;
    m_memory.lwrite8(dstPhys, m_memory.lread8(srcPhys));

    int32_t diff = m_cpu.directionFlag() ? -1 : 1;
    if (m_hasPrefix67) {
      m_cpu.setReg32(EDI, dstOff + diff);
      m_cpu.setReg32(ESI, srcOff + diff);
    } else {
      m_cpu.setReg16(DI, static_cast<uint16_t>(dstOff + diff));
      m_cpu.setReg16(SI, static_cast<uint16_t>(srcOff + diff));
    }
    break;
  }
  case 0xA5: { // MOVSW/MOVSD
    LOG_CPU("MOVSW/D");
    uint8_t srcSeg = (m_segmentOverride != 0xFF) ? m_segmentOverride : DS;
    uint32_t srcOff = m_hasPrefix67 ? m_cpu.getReg32(ESI) : m_cpu.getReg16(SI);
    uint32_t dstOff = m_hasPrefix67 ? m_cpu.getReg32(EDI) : m_cpu.getReg16(DI);

    if (m_hasPrefix66) {
      uint32_t dstPhys = m_segBase[ES] + dstOff;
      uint32_t srcPhys = m_segBase[srcSeg] + srcOff;
      uint32_t srcVal = m_memory.lread32(srcPhys);
      m_memory.lwrite32(dstPhys, srcVal);
      int32_t diff = m_cpu.directionFlag() ? -4 : 4;
      if (m_hasPrefix67) {
        m_cpu.setReg32(EDI, dstOff + diff);
        m_cpu.setReg32(ESI, srcOff + diff);
      } else {
        m_cpu.setReg16(DI, static_cast<uint16_t>(dstOff + diff));
        m_cpu.setReg16(SI, static_cast<uint16_t>(srcOff + diff));
      }
    } else {
      uint32_t dstPhys = m_segBase[ES] + dstOff;
      uint32_t srcPhys = m_segBase[srcSeg] + srcOff;
      uint16_t srcVal = m_memory.lread16(srcPhys);
      m_memory.lwrite16(dstPhys, srcVal);
      int32_t diff = m_cpu.directionFlag() ? -2 : 2;
      if (m_hasPrefix67) {
        m_cpu.setReg32(EDI, dstOff + diff);
        m_cpu.setReg32(ESI, srcOff + diff);
      } else {
        m_cpu.setReg16(DI, static_cast<uint16_t>(dstOff + diff));
        m_cpu.setReg16(SI, static_cast<uint16_t>(srcOff + diff));
      }
    }
    break;
  }
  case 0xA6: { // CMPSB
    LOG_CPU("CMPSB");
    uint8_t srcSegC8 = (m_segmentOverride != 0xFF) ? m_segmentOverride : DS;
    uint8_t val1 = m_memory.lread8(
        m_segBase[srcSegC8] +
        (m_hasPrefix67 ? m_cpu.getReg32(ESI) : m_cpu.getReg16(SI)));
    uint8_t val2 =
        m_memory.lread8(m_segBase[ES] + (m_hasPrefix67 ? m_cpu.getReg32(EDI)
                                                      : m_cpu.getReg16(DI)));
    aluOp(7, val1, val2, 8); // CMP
    int32_t diff = m_cpu.directionFlag() ? -1 : 1;
    if (m_hasPrefix67) {
      m_cpu.setReg32(ESI, m_cpu.getReg32(ESI) + diff);
      m_cpu.setReg32(EDI, m_cpu.getReg32(EDI) + diff);
    } else {
      m_cpu.setReg16(SI, static_cast<uint16_t>(m_cpu.getReg16(SI) + diff));
      m_cpu.setReg16(DI, static_cast<uint16_t>(m_cpu.getReg16(DI) + diff));
    }
    break;
  }
  case 0xA7: { // CMPSW/CMPSD
    uint8_t srcSegCW = (m_segmentOverride != 0xFF) ? m_segmentOverride : DS;
    if (m_hasPrefix66) {
      uint32_t val1 = m_memory.lread32(
          m_segBase[srcSegCW] +
          (m_hasPrefix67 ? m_cpu.getReg32(ESI) : m_cpu.getReg16(SI)));
      uint32_t val2 =
          m_memory.lread32(m_segBase[ES] + (m_hasPrefix67 ? m_cpu.getReg32(EDI)
                                                         : m_cpu.getReg16(DI)));
      aluOp(7, val1, val2, 32);
      int32_t diff = m_cpu.directionFlag() ? -4 : 4;
      if (m_hasPrefix67) {
        m_cpu.setReg32(ESI, m_cpu.getReg32(ESI) + diff);
        m_cpu.setReg32(EDI, m_cpu.getReg32(EDI) + diff);
      } else {
        m_cpu.setReg16(SI, static_cast<uint16_t>(m_cpu.getReg16(SI) + diff));
        m_cpu.setReg16(DI, static_cast<uint16_t>(m_cpu.getReg16(DI) + diff));
      }
    } else {
      uint16_t val1 = m_memory.lread16(
          m_segBase[srcSegCW] +
          (m_hasPrefix67 ? m_cpu.getReg32(ESI) : m_cpu.getReg16(SI)));
      uint16_t val2 =
          m_memory.lread16(m_segBase[ES] + (m_hasPrefix67 ? m_cpu.getReg32(EDI)
                                                         : m_cpu.getReg16(DI)));
      aluOp(7, val1, val2, 16);
      int32_t diff = m_cpu.directionFlag() ? -2 : 2;
      if (m_hasPrefix67) {
        m_cpu.setReg32(ESI, m_cpu.getReg32(ESI) + diff);
        m_cpu.setReg32(EDI, m_cpu.getReg32(EDI) + diff);
      } else {
        m_cpu.setReg16(SI, static_cast<uint16_t>(m_cpu.getReg16(SI) + diff));
        m_cpu.setReg16(DI, static_cast<uint16_t>(m_cpu.getReg16(DI) + diff));
      }
    }
    break;
  }
  case 0xAA: { // STOSB
    LOG_CPU("STOSB");
    uint32_t dstOff = m_hasPrefix67 ? m_cpu.getReg32(EDI) : m_cpu.getReg16(DI);
    m_memory.lwrite8(m_segBase[ES] + dstOff, m_cpu.getReg8(AL));
    int32_t diff = m_cpu.directionFlag() ? -1 : 1;
    if (m_hasPrefix67)
      m_cpu.setReg32(EDI, dstOff + diff);
    else
      m_cpu.setReg16(DI, static_cast<uint16_t>(dstOff + diff));
    break;
  }
  case 0xAB: { // STOSW/STOSD
    LOG_CPU("STOSW/D");
    uint32_t dstOff = m_hasPrefix67 ? m_cpu.getReg32(EDI) : m_cpu.getReg16(DI);
    if (m_hasPrefix66) {
      m_memory.lwrite32(m_segBase[ES] + dstOff, m_cpu.getReg32(EAX));
      int32_t diff = m_cpu.directionFlag() ? -4 : 4;
      if (m_hasPrefix67)
        m_cpu.setReg32(EDI, dstOff + diff);
      else
        m_cpu.setReg16(DI, static_cast<uint16_t>(dstOff + diff));
    } else {
      m_memory.lwrite16(m_segBase[ES] + dstOff, m_cpu.getReg16(AX));
      int32_t diff = m_cpu.directionFlag() ? -2 : 2;
      if (m_hasPrefix67)
        m_cpu.setReg32(EDI, dstOff + diff);
      else
        m_cpu.setReg16(DI, static_cast<uint16_t>(dstOff + diff));
    }
    break;
  }
  case 0xAC: { // LODSB
    LOG_CPU("LODSB");
    uint8_t srcSeg = (m_segmentOverride != 0xFF) ? m_segmentOverride : DS;
    uint32_t srcOff = m_hasPrefix67 ? m_cpu.getReg32(ESI) : m_cpu.getReg16(SI);
    m_cpu.setReg8(AL, m_memory.lread8(m_segBase[srcSeg] + srcOff));
    int32_t diff = m_cpu.directionFlag() ? -1 : 1;
    if (m_hasPrefix67)
      m_cpu.setReg32(ESI, srcOff + diff);
    else
      m_cpu.setReg16(SI, static_cast<uint16_t>(srcOff + diff));
    break;
  }
  case 0xAD: { // LODSW/LODSD
    LOG_CPU("LODSW/D");
    uint8_t srcSeg = (m_segmentOverride != 0xFF) ? m_segmentOverride : DS;
    uint32_t srcOff = m_hasPrefix67 ? m_cpu.getReg32(ESI) : m_cpu.getReg16(SI);
    if (m_hasPrefix66) {
      m_cpu.setReg32(EAX, m_memory.lread32(m_segBase[srcSeg] + srcOff));
      int32_t diff = m_cpu.directionFlag() ? -4 : 4;
      if (m_hasPrefix67)
        m_cpu.setReg32(ESI, srcOff + diff);
      else
        m_cpu.setReg16(SI, static_cast<uint16_t>(srcOff + diff));
    } else {
      m_cpu.setReg16(AX, m_memory.lread16(m_segBase[srcSeg] + srcOff));
      int32_t diff = m_cpu.directionFlag() ? -2 : 2;
      if (m_hasPrefix67)
        m_cpu.setReg32(ESI, srcOff + diff);
      else
        m_cpu.setReg16(SI, static_cast<uint16_t>(srcOff + diff));
    }
    break;
  }
  case 0xAE: { // SCASB
    uint8_t val1 = m_cpu.getReg8(AL);
    uint8_t val2 =
        m_memory.lread8(m_segBase[ES] + (m_hasPrefix67 ? m_cpu.getReg32(EDI)
                                                      : m_cpu.getReg16(DI)));
    aluOp(7, val1, val2, 8); // CMP
    int32_t diff = m_cpu.directionFlag() ? -1 : 1;
    if (m_hasPrefix67)
      m_cpu.setReg32(EDI, m_cpu.getReg32(EDI) + diff);
    else
      m_cpu.setReg16(DI, static_cast<uint16_t>(m_cpu.getReg16(DI) + diff));
    break;
  }
  case 0xAF: { // SCASW/SCASD
    if (m_hasPrefix66) {
      uint32_t val1 = m_cpu.getReg32(EAX);
      uint32_t val2 =
          m_memory.lread32(m_segBase[ES] + (m_hasPrefix67 ? m_cpu.getReg32(EDI)
                                                         : m_cpu.getReg16(DI)));
      aluOp(7, val1, val2, 32);
      int32_t diff = m_cpu.directionFlag() ? -4 : 4;
      if (m_hasPrefix67)
        m_cpu.setReg32(EDI, m_cpu.getReg32(EDI) + diff);
      else
        m_cpu.setReg16(DI, static_cast<uint16_t>(m_cpu.getReg16(DI) + diff));
    } else {
      uint16_t val1 = m_cpu.getReg16(AX);
      uint16_t val2 =
          m_memory.lread16(m_segBase[ES] + (m_hasPrefix67 ? m_cpu.getReg32(EDI)
                                                         : m_cpu.getReg16(DI)));
      aluOp(7, val1, val2, 16);
      int32_t diff = m_cpu.directionFlag() ? -2 : 2;
      if (m_hasPrefix67)
        m_cpu.setReg32(EDI, m_cpu.getReg32(EDI) + diff);
      else
        m_cpu.setReg16(DI, static_cast<uint16_t>(m_cpu.getReg16(DI) + diff));
    }
    break;
  }

  // Group 2 (Rotates/Shifts)
  case 0xC0:
  case 0xC1:
  case 0xD0:
  case 0xD1:
  case 0xD2:
  case 0xD3: {
    ModRM modrm = decodeModRM(fetch8());
    // For C0/C1: displacement bytes (if any) come before the immediate count
    // in the instruction stream.  Resolve the EA now so fetch8() below reads
    // the immediate, not the displacement.
    if ((opcode == 0xC0 || opcode == 0xC1) && modrm.mod != 3) {
      if (m_hasPrefix67)
        getEffectiveAddress32(modrm);
      else
        getEffectiveAddress16(modrm);
    }
    uint8_t count =
        (opcode == 0xC0 || opcode == 0xC1)
            ? fetch8()
            : ((opcode == 0xD0 || opcode == 0xD1) ? 1 : m_cpu.getReg8(CL));


    if (opcode == 0xC0 || opcode == 0xD0 || opcode == 0xD2) {
      writeModRM8(modrm, static_cast<uint8_t>(
                             shiftRotate(modrm.reg, readModRM8(modrm), count, 8)));
    } else if (m_hasPrefix66) {
      writeModRM32(modrm, shiftRotate(modrm.reg, readModRM32(modrm), count, 32));
    } else {
      writeModRM16(modrm, static_cast<uint16_t>(
                              shiftRotate(modrm.reg, readModRM16(modrm), count, 16)));
    }
    break;
  }

  case 0x86: { // XCHG r/m8, r8
    ModRM modrm = decodeModRM(fetch8());
    uint8_t rmVal = readModRM8(modrm);
    writeModRM8(modrm, m_cpu.getReg8(modrm.reg));
    m_cpu.setReg8(modrm.reg, rmVal);
    break;
  }

  // XCHG
  case 0x87: {
    ModRM modrm = decodeModRM(fetch8());
    if (m_hasPrefix66) {
      uint32_t rmVal = readModRM32(modrm);
      writeModRM32(modrm, m_cpu.getReg32(modrm.reg));
      m_cpu.setReg32(modrm.reg, rmVal);
    } else {
      uint16_t rmVal = readModRM16(modrm);
      writeModRM16(modrm, m_cpu.getReg16(modrm.reg));
      m_cpu.setReg16(modrm.reg, rmVal);
    }
    break;
  }
  case 0x91:
  case 0x92:
  case 0x93:
  case 0x94:
  case 0x95:
  case 0x96:
  case 0x97: {
    uint8_t reg = opcode & 0x07;
    if (m_hasPrefix66) {
      uint32_t val = m_cpu.getReg32(EAX);
      m_cpu.setReg32(EAX, m_cpu.getReg32(reg));
      m_cpu.setReg32(reg, val);
    } else {
      uint16_t val = m_cpu.getReg16(AX);
      m_cpu.setReg16(AX, m_cpu.getReg16(reg));
      m_cpu.setReg16(reg, val);
    }
    break;
  }

  case 0xF5:
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() ^ FLAG_CARRY);
    break; // CMC
  case 0xF8:
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~0x0001);
    break; // CLC
  case 0xF9:
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() | 0x0001);
    break; // STC
  case 0xFA: // CLI
    if (m_cpu.nativeProtection() && !interruptFlagAccess(false))
      break;
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~0x0200);
    break;
  case 0xFB: // STI
    if (m_cpu.nativeProtection() && !interruptFlagAccess(true))
      break;
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() | 0x0200);
    m_cpu.beginInterruptShadow();
    break;
  case 0xFC:
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~0x0400);
    break; // CLD
  case 0xFD:
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() | 0x0400);
    break; // STD

  // Group 4/5
  case 0xFE:
  case 0xFF: {
    ModRM modrm = decodeModRM(fetch8());
    if (opcode == 0xFE) { // Group 4
      if (modrm.reg == 0)
        writeModRM8(modrm, static_cast<uint8_t>(incOp(readModRM8(modrm), 8))); // INC rm8
      else if (modrm.reg == 1)
        writeModRM8(modrm, static_cast<uint8_t>(decOp(readModRM8(modrm), 8))); // DEC rm8
      break;
    }
    // Group 5
    if (m_hasPrefix66) {
      uint32_t val = (modrm.reg < 2 || modrm.reg == 6) ? readModRM32(modrm) : 0;
      switch (modrm.reg) {
      case 0:
        writeModRM32(modrm, incOp(val, 32));
        break;
      case 1:
        writeModRM32(modrm, decOp(val, 32));
        break;
      case 2: {
        uint32_t target = readModRM32(modrm);
        m_cpu.push32(m_cpu.getEIP());
        m_cpu.setEIP(target);
        break;
      }
      case 3: { // CALL FAR
        uint32_t addr = m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                      : getEffectiveAddress16(modrm);
        uint32_t jumpIP = m_memory.lread32(addr);
        uint16_t jumpCS = m_memory.lread16(addr + 4);
        if (m_cpu.nativeProtection()) {
          nativeFarTransfer(jumpCS, jumpIP, true, true);
          break;
        }
        m_cpu.push32(m_cpu.getSegReg(CS));
        m_cpu.push32(m_cpu.getEIP());
        loadSegment(CS, jumpCS);
        m_cpu.setEIP(jumpIP);
        break;
      }
      case 4:
        m_cpu.setEIP(readModRM32(modrm));
        break;
      case 5: { // JMP FAR
        uint32_t addr = m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                      : getEffectiveAddress16(modrm);
        uint32_t jumpIP = m_memory.lread32(addr);
        uint16_t jumpCS = m_memory.lread16(addr + 4);
        if (m_cpu.nativeProtection()) {
          nativeFarTransfer(jumpCS, jumpIP, false, true);
          break;
        }
        loadSegment(CS, jumpCS);
        m_cpu.setEIP(jumpIP);
        break;
      }
      case 6:
        m_cpu.push32(val);
        break;
      default:
        m_cpu.setEIP(m_instrStartEIP); // #UD reports the faulting instruction
        triggerInterrupt(6);
        break;
      }
    } else {
      uint16_t val = (modrm.reg < 2 || modrm.reg == 6) ? readModRM16(modrm) : 0;
      switch (modrm.reg) {
      case 0:
        writeModRM16(modrm, static_cast<uint16_t>(incOp(val, 16)));
        break;
      case 1:
        writeModRM16(modrm, static_cast<uint16_t>(decOp(val, 16)));
        break;
      case 2: {
        uint16_t target = readModRM16(modrm);
        m_cpu.push16(static_cast<uint16_t>(m_cpu.getEIP()));
        m_cpu.setEIP(target);
        break;
      }
      case 3: { // CALL FAR
        uint32_t addr = m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                      : getEffectiveAddress16(modrm);
        uint16_t jumpIP = m_memory.lread16(addr);
        uint16_t jumpCS = m_memory.lread16(addr + 2);
        if (m_cpu.nativeProtection()) {
          nativeFarTransfer(jumpCS, jumpIP, true, false);
          break;
        }
        m_cpu.push16(m_cpu.getSegReg(CS));
        m_cpu.push16(static_cast<uint16_t>(m_cpu.getEIP()));
        loadSegment(CS, jumpCS);
        m_cpu.setEIP(jumpIP);
        break;
      }
      case 4:
        m_cpu.setEIP(readModRM16(modrm));
        break;
      case 5: { // JMP FAR
        uint32_t addr = m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                      : getEffectiveAddress16(modrm);
        uint16_t jumpIP = m_memory.lread16(addr);
        uint16_t jumpCS = m_memory.lread16(addr + 2);
        if (m_cpu.nativeProtection()) {
          nativeFarTransfer(jumpCS, jumpIP, false, false);
          break;
        }
        loadSegment(CS, jumpCS);
        m_cpu.setEIP(jumpIP);
        break;
      }
      case 6:
        m_cpu.push16(val);
        break;
      default:
        m_cpu.setEIP(m_instrStartEIP); // #UD reports the faulting instruction
        triggerInterrupt(6);
        break;
      }
    }
    break;
  }

  // Return / Branch
  case 0xC3: { // RET Near
    uint32_t eip = m_hasPrefix66 ? m_cpu.pop32() : m_cpu.pop16();
    m_cpu.setEIP(eip);
    break;
  }
  case 0xC2: { // RET imm16 Near
    uint16_t imm = fetch16();
    uint32_t eip = m_hasPrefix66 ? m_cpu.pop32() : m_cpu.pop16();
    if (m_cpu.is32BitStack())
      m_cpu.setReg32(ESP, m_cpu.getReg32(ESP) + imm);
    else
      m_cpu.setReg16(SP, static_cast<uint16_t>(m_cpu.getReg16(SP) + imm));
    m_cpu.setEIP(eip);
    break;
  }
  case 0xCB: { // RETF Far
    if (m_cpu.nativeProtection()) {
      nativeRetf(0, m_hasPrefix66);
      break;
    }
    uint32_t eip;
    uint16_t cs;
    if (m_hasPrefix66) {
      eip = m_cpu.pop32();
      cs = static_cast<uint16_t>(m_cpu.pop32() & 0xFFFF);
    } else {
      eip = m_cpu.pop16();
      cs = m_cpu.pop16();
    }
    loadSegment(CS, cs);
    m_cpu.setEIP(eip);
    // If RETF returns to a dpmiStackSwitch frame's saved CS:EIP,
    // restore the full interrupted state (same as IRET path).
    {
      auto poppedFrame = m_cpu.popDpmiFrameByCSEIP(cs, eip);
      if (poppedFrame.framePhysAddr != 0 && poppedFrame.dpmiStackSwitch) {
        m_cpu.setEIP(poppedFrame.origEIP);
        m_cpu.setEFLAGS(poppedFrame.origEFLAGS);
        loadSegment(SS, poppedFrame.origSS);
        m_cpu.setReg32(ESP, poppedFrame.origESP);
        loadSegment(DS, poppedFrame.origDS);
        loadSegment(ES, poppedFrame.origES);
        m_cpu.setReg32(EAX, poppedFrame.savedEAX);
        m_cpu.setReg32(EBX, poppedFrame.savedEBX);
        m_cpu.setReg32(ECX, poppedFrame.savedECX);
        m_cpu.setReg32(EDX, poppedFrame.savedEDX);
        m_cpu.setReg32(ESI, poppedFrame.savedESI);
        m_cpu.setReg32(EDI, poppedFrame.savedEDI);
        m_cpu.setReg32(EBP, poppedFrame.savedEBP);
        loadSegment(FS, poppedFrame.savedFS);
        loadSegment(GS, poppedFrame.savedGS);
      }
    }
    break;
  }
  case 0xCA: { // RETF imm16 Far
    uint16_t imm = fetch16();
    if (m_cpu.nativeProtection()) {
      nativeRetf(imm, m_hasPrefix66);
      break;
    }
    uint32_t eip;
    uint16_t cs;
    if (m_hasPrefix66) {
      eip = m_cpu.pop32();
      cs = static_cast<uint16_t>(m_cpu.pop32() & 0xFFFF);
    } else {
      eip = m_cpu.pop16();
      cs = m_cpu.pop16();
    }
    if (m_cpu.is32BitStack())
      m_cpu.setReg32(ESP, m_cpu.getReg32(ESP) + imm);
    else
      m_cpu.setReg16(SP, static_cast<uint16_t>(m_cpu.getReg16(SP) + imm));
    loadSegment(CS, cs);
    m_cpu.setEIP(eip);
    // If RETF returns to a dpmiStackSwitch frame's saved CS:EIP,
    // restore the full interrupted state (same as IRET path).
    {
      auto poppedFrame = m_cpu.popDpmiFrameByCSEIP(cs, eip);
      if (poppedFrame.framePhysAddr != 0 && poppedFrame.dpmiStackSwitch) {
        m_cpu.setEIP(poppedFrame.origEIP);
        m_cpu.setEFLAGS(poppedFrame.origEFLAGS);
        loadSegment(SS, poppedFrame.origSS);
        m_cpu.setReg32(ESP, poppedFrame.origESP);
        loadSegment(DS, poppedFrame.origDS);
        loadSegment(ES, poppedFrame.origES);
        m_cpu.setReg32(EAX, poppedFrame.savedEAX);
        m_cpu.setReg32(EBX, poppedFrame.savedEBX);
        m_cpu.setReg32(ECX, poppedFrame.savedECX);
        m_cpu.setReg32(EDX, poppedFrame.savedEDX);
        m_cpu.setReg32(ESI, poppedFrame.savedESI);
        m_cpu.setReg32(EDI, poppedFrame.savedEDI);
        m_cpu.setReg32(EBP, poppedFrame.savedEBP);
        loadSegment(FS, poppedFrame.savedFS);
        loadSegment(GS, poppedFrame.savedGS);
      }
    }
    break;
  }
  case 0xE8: { // CALL rel
    if (m_hasPrefix66) {
      int32_t rel = static_cast<int32_t>(fetch32());
      uint32_t retAddr = m_cpu.getEIP();
      m_cpu.push32(retAddr);
      m_cpu.setEIP(m_cpu.getEIP() + rel);
    } else {
      int16_t rel = static_cast<int16_t>(fetch16());
      uint16_t retAddr = static_cast<uint16_t>(m_cpu.getEIP());
      uint16_t target = static_cast<uint16_t>(retAddr + rel);
      m_cpu.push16(retAddr);
      m_cpu.setEIP(target);
    }
    break;
  }
  case 0x9A: { // CALL far imm16:imm16/32
    if (m_cpu.nativeProtection()) {
      const uint32_t off = m_hasPrefix66 ? fetch32() : fetch16();
      const uint16_t sel = fetch16();
      nativeFarTransfer(sel, off, true, m_hasPrefix66);
      break;
    }
    if (m_hasPrefix66) {
      uint32_t eip = fetch32();
      uint16_t cs = fetch16();
      m_cpu.push32(
          m_cpu.getSegReg(CS)); // Realistically pushes 16-bit CS padded to 32
      m_cpu.push32(m_cpu.getEIP());
      loadSegment(CS, cs);
      m_cpu.setEIP(eip);
    } else {
      uint16_t ip = fetch16();
      uint16_t cs = fetch16();
      m_cpu.push16(m_cpu.getSegReg(CS));
      m_cpu.push16(static_cast<uint16_t>(m_cpu.getEIP()));
      loadSegment(CS, cs);
      m_cpu.setEIP(ip);
    }
    break;
  }
  case 0xE9: { // JMP rel16/32
    if (m_hasPrefix66) {
      int32_t rel = static_cast<int32_t>(fetch32());
      m_cpu.setEIP(m_cpu.getEIP() + rel);
    } else {
      int16_t rel = static_cast<int16_t>(fetch16());
      m_cpu.setEIP(static_cast<uint16_t>(m_cpu.getEIP() + rel));
    }
    break;
  }
  case 0xEA: { // JMP far imm16:imm16/32
    if (m_cpu.nativeProtection()) {
      const uint32_t off = m_hasPrefix66 ? fetch32() : fetch16();
      const uint16_t sel = fetch16();
      nativeFarTransfer(sel, off, false, m_hasPrefix66);
      break;
    }
    if (m_hasPrefix66) {
      uint32_t eip = fetch32();
      uint16_t cs = fetch16();
      loadSegment(CS, cs);
      m_cpu.setEIP(eip);
    } else {
      uint16_t ip = fetch16();
      uint16_t cs = fetch16();
      loadSegment(CS, cs);
      m_cpu.setEIP(ip);
    }
    break;
  }
  case 0xEB: { // JMP rel8
    int8_t disp = static_cast<int8_t>(fetch8());
    m_cpu.setEIP(m_cpu.getEIP() + disp);
    break;
  }

  // Immediate to Reg Moves
  case 0xB0:
  case 0xB1:
  case 0xB2:
  case 0xB3:
  case 0xB4:
  case 0xB5:
  case 0xB6:
  case 0xB7:
    m_cpu.setReg8(opcode & 0x07, fetch8());
    break;
  case 0xB8:
  case 0xB9:
  case 0xBA:
  case 0xBB:
  case 0xBC:
  case 0xBD:
  case 0xBE:
  case 0xBF:
    if (m_hasPrefix66)
      m_cpu.setReg32(opcode & 0x07, fetch32());
    else
      m_cpu.setReg16(opcode & 0x07, fetch16());
    break;

  // I/O: IN/OUT AL/AX/EAX with an imm8 (E4-E7) or DX (EC-EF) port.
  // Under guest-owned protection, CPL > IOPL and V86 mode consult the
  // TSS I/O permission bitmap (checkIOPermission).
  case 0xE4:
  case 0xE5:
  case 0xE6:
  case 0xE7:
  case 0xEC:
  case 0xED:
  case 0xEE:
  case 0xEF: {
    const uint16_t port = (opcode & 0x08) ? m_cpu.getReg16(DX) : fetch8();
    const uint32_t size = (opcode & 1) ? (m_hasPrefix66 ? 4 : 2) : 1;
    if (!checkIOPermission(port, size))
      break;
    if (!(opcode & 2)) { // IN
      if (size == 1)
        m_cpu.setReg8(AL, m_iobus.read8(port));
      else if (size == 2)
        m_cpu.setReg16(AX, m_iobus.read16(port));
      else
        m_cpu.setReg32(EAX, m_iobus.read32(port));
    } else if (size == 1) {
      m_iobus.write8(port, m_cpu.getReg8(AL));
    } else if (size == 2) {
      m_iobus.write16(port, m_cpu.getReg16(AX));
    } else {
      m_iobus.write32(port, m_cpu.getReg32(EAX));
    }
    break;
  }

  case 0xD6: { // SALC – Set AL from Carry (undocumented Intel; used by Borland
               // RTL)
    m_cpu.setReg8(AL, (m_cpu.getEFLAGS() & FLAG_CARRY) ? 0xFF : 0x00);
    break;
  }

  case 0xF1: // INT1 / ICEBP: a debug trap through vector 1
    if (m_cpu.nativeProtection())
      nativeInterrupt(1, false, false, 0);
    else
      triggerInterrupt(1);
    break;
  case 0xF4: {
    if (!requireCPL0()) // HLT at CPL > 0 or in V86 mode: #GP(0)
      break;
    uint16_t haltCs = m_cpu.getSegReg(CS);
    uint32_t haltEip = m_cpu.getEIP() - 1;
    LOG_DEBUG("HLT at ", std::hex, haltCs, ":", haltEip);
    // DPMI thunk error bailout: if HLT fires inside the thunk code and
    // there's an outermost dpmiStackSwitch frame (the app's DPMI call),
    // the thunk has entered its fatal error path. Restore the app's
    // state from the outermost frame with CF=1 to signal error.
    if (m_cpu.hleStackSize() > 0) {
      auto *outerFrame = m_cpu.peekOutermostDpmiFrame();
      if (outerFrame && outerFrame->origCS != 0 && haltCs != outerFrame->origCS) {
        LOG_DEBUG("DPMI thunk error bailout: restoring to CS:EIP=0x",
                 std::hex, outerFrame->origCS, ":", outerFrame->origEIP,
                 " SS:ESP=0x", outerFrame->origSS, ":", outerFrame->origESP,
                 " origAX=0x", outerFrame->savedEAX,
                 " vec=0x", (int)outerFrame->vector,
                 " hleDepth=", std::dec, m_cpu.hleStackSize());
        loadSegment(CS, outerFrame->origCS);
        m_cpu.setEIP(outerFrame->origEIP);
        uint32_t eflags = outerFrame->origEFLAGS | 1; // Set CF for error
        m_cpu.setEFLAGS(eflags);
        loadSegment(SS, outerFrame->origSS);
        m_cpu.setReg32(ESP, outerFrame->origESP);
        loadSegment(DS, outerFrame->origDS);
        loadSegment(ES, outerFrame->origES);
        // Send EOI for all HW IRQ vectors in the HLE stack so the PIC
        // unblocks future interrupts (especially keyboard IRQ1).
        for (size_t i = 0; i < m_cpu.hleStackSize(); ++i) {
          uint8_t v = m_cpu.hleFrameAt(i).vector;
          bool isHwIrq = (v >= 0x08 && v <= 0x0F) || (v >= 0x70 && v <= 0x77);
          if (isHwIrq) {
            m_bios.sendEOI(v);
          }
        }
        // Clear all HLE frames — the DPMI call is aborted
        while (m_cpu.hleStackSize() > 0)
          m_cpu.popHLEFrame();
        break;
      }
    }
    m_cpu.halt(); // wait for the next interrupt (host callback)
    break;
  }

  default:
    LOG_WARN("Unknown opcode 0x", std::hex, static_cast<int>(opcode),
             " at CS:EIP ", m_cpu.getSegReg(CS), ":", m_cpu.getEIP() - 1);
    m_cpu.setEIP(m_instrStartEIP); // #UD reports the faulting instruction
    triggerInterrupt(6);
    break;
  }
}

void InstructionDecoder::executeOpcode0F(uint8_t opcode) {
  LOG_CPU("Opcode0F: 0x", std::hex, (int)opcode, " at CS:EIP ",
          m_cpu.getSegReg(CS), ":", m_cpu.getEIP() - 1);
  switch (opcode) {
  case 0x00: { // Group 6
    ModRM modrm = decodeModRM(fetch8());
    if ((m_cpu.getEFLAGSNonArith() & eflags::kVM) && m_cpu.nativeProtection()) {
      raiseException(6); // not recognised in virtual-8086 mode
      break;
    }
    if (m_cpu.nativeProtection() && (modrm.reg == 2 || modrm.reg == 3)) {
      if (!requireCPL0())
        break;
      const uint16_t selector = readModRM16(modrm);
      if (modrm.reg == 2)
        nativeLoadLDT(selector);
      else
        nativeLoadTR(selector);
      break;
    }
    switch (modrm.reg) {
    case 0: // SLDT
      writeModRM16(modrm, m_cpu.getLDTRSelector());
      break;
    case 1: // STR
      writeModRM16(modrm, m_cpu.getTRSelector());
      break;
    case 2: { // LLDT
      uint16_t selector = readModRM16(modrm);
      LOG_DEBUG("[CPU] LLDT selector: 0x", std::hex, selector);
      m_cpu.setLDTRSelector(selector);
      if (selector == 0) {
        m_cpu.setLDTR({0, 0});
      } else {
        uint32_t gdtBase = m_cpu.getGDTR().base;
        uint32_t entryAddr = gdtBase + (selector & ~7);
        uint32_t low = m_memory.lread32(entryAddr);
        uint32_t high = m_memory.lread32(entryAddr + 4);
        Descriptor desc = decodeDescriptor(low, high);
        m_cpu.setLDTR({static_cast<uint16_t>(desc.limit & 0xFFFF), desc.base});
        LOG_DEBUG("  LDT base: 0x", std::hex, desc.base, " limit: 0x",
                  desc.limit);
      }
      break;
    }
    case 3: { // LTR
      uint16_t selector = readModRM16(modrm);
      LOG_DEBUG("[CPU] LTR selector: 0x", std::hex, selector);
      m_cpu.setTRSelector(selector);
      if (selector == 0) {
        m_cpu.setTR({0, 0});
      } else {
        uint32_t gdtBase = m_cpu.getGDTR().base;
        uint32_t entryAddr = gdtBase + (selector & ~7);
        uint32_t low = m_memory.lread32(entryAddr);
        uint32_t high = m_memory.lread32(entryAddr + 4);
        Descriptor desc = decodeDescriptor(low, high);
        m_cpu.setTR({static_cast<uint16_t>(desc.limit & 0xFFFF), desc.base});
        LOG_DEBUG("  Task Register base: 0x", std::hex, desc.base, " limit: 0x",
                  desc.limit);
      }
      break;
    }
    case 4:   // VERR r/m16
    case 5: { // VERW r/m16
      const uint16_t selector = readModRM16(modrm);
      bool ok = false;
      if ((selector & 0xFFFC) != 0) {
        const auto &table =
            (selector & 4) ? m_cpu.getLDTR() : m_cpu.getGDTR();
        const uint32_t offset = selector & 0xFFF8u;
        if (offset + 7 <= table.limit) {
          const uint32_t high = m_memory.lread32(table.base + offset + 4);
          const bool present = (high & 0x8000) != 0;
          const bool codeOrData = (high & 0x1000) != 0;
          const bool isCode = (high & 0x0800) != 0;
          const bool rwBit = (high & 0x0200) != 0; // readable / writable
          if (present && codeOrData)
            ok = (modrm.reg == 4) ? (!isCode || rwBit) : (!isCode && rwBit);
        }
      }
      uint32_t flags = m_cpu.getEFLAGS();
      m_cpu.setEFLAGS(ok ? (flags | FLAG_ZERO) : (flags & ~FLAG_ZERO));
      break;
    }
    default:
      LOG_WARN("Group 6 (0x0F 0x00) sub-opcode ", (int)modrm.reg,
               " not implemented.");
      m_cpu.setEIP(m_instrStartEIP); // #UD reports the faulting instruction
      triggerInterrupt(6);
      break;
    }
    break;
  }
  case 0x01: { // Group 7
    ModRM modrm = decodeModRM(fetch8());
    switch (modrm.reg) {
    case 0: { // SGDT
      uint32_t addr = m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                    : getEffectiveAddress16(modrm);
      m_memory.lwrite16(addr, m_cpu.getGDTR().limit);
      // SGDT/SIDT always store 24 bits in 16-bit mode, 32 bits in 32-bit mode
      // Actually, Intel says: "size of the operand is always 6 bytes"
      // "In 16-bit mode, only 24 bits are stored. In 32-bit mode, 32 bits."
      m_memory.lwrite32(addr + 2, m_cpu.getGDTR().base &
                                     (m_hasPrefix66 ? 0xFFFFFFFF : 0xFFFFFF));
      break;
    }
    case 1: { // SIDT
      uint32_t addr = m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                    : getEffectiveAddress16(modrm);
      m_memory.lwrite16(addr, m_cpu.getIDTR().limit);
      m_memory.lwrite32(addr + 2, m_cpu.getIDTR().base &
                                     (m_hasPrefix66 ? 0xFFFFFFFF : 0xFFFFFF));
      break;
    }
    case 2: { // LGDT
      if (!requireCPL0())
        break;
      uint32_t addr = m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                    : getEffectiveAddress16(modrm);
      uint16_t limit = m_memory.lread16(addr);
      uint32_t base = m_memory.lread32(addr + 2);
      if (!m_hasPrefix66)
        base &= 0xFFFFFF;
      LOG_DEBUG("[CPU] LGDT base=", std::hex, base, " limit=", limit);
      m_cpu.setGDTR({limit, base});
      break;
    }
    case 3: { // LIDT
      if (!requireCPL0())
        break;
      uint32_t addr = m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                    : getEffectiveAddress16(modrm);
      uint16_t limit = m_memory.lread16(addr);
      uint32_t base = m_memory.lread32(addr + 2);
      if (!m_hasPrefix66)
        base &= 0xFFFFFF;
      LOG_DEBUG("[CPU] LIDT base=", std::hex, base, " limit=", limit);
      m_cpu.setIDTR({limit, base});
      break;
    }
    case 4: // SMSW
      writeModRM16(modrm, m_cpu.getCR(0) & 0xFFFF);
      break;
    case 6: { // LMSW
      if (!requireCPL0())
        break;
      // LMSW loads PE, MP, EM and TS only, and cannot clear PE.
      const uint32_t cur = m_cpu.getCR(0);
      const uint16_t new_msw = readModRM16(modrm);
      const uint32_t newVal = (cur & ~0xFu) | (new_msw & 0xFu) | (cur & 1u);
      LOG_DEBUG("[CPU] LMSW = ", std::hex, new_msw);
      const bool enteringPM = (newVal & 1) && !(m_cpu.getCR(0) & 1);
      m_cpu.setCR(0, newVal);
      if (enteringPM)
        m_cpu.setNativeProtection(true);
      break;
    }
    case 7: { // INVLPG m
      if (!requireFeature(feature::k486))
        break;
      if (modrm.mod == 3) {
        raiseException(6);
        break;
      }
      if (!requireCPL0())
        break;
      uint32_t addr = m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                    : getEffectiveAddress16(modrm);
      m_memory.invalidatePage(addr);
      break;
    }
    default:
      LOG_WARN("Group 7 (0x0F 0x01) sub-opcode ", (int)modrm.reg,
               " not implemented.");
      m_cpu.setEIP(m_instrStartEIP); // #UD reports the faulting instruction
      triggerInterrupt(6);
      break;
    }
    break;
  }
  case 0x02: { // LAR r, r/m
    ModRM modrm = decodeModRM(fetch8());
    if ((m_cpu.getEFLAGSNonArith() & eflags::kVM) && m_cpu.nativeProtection()) {
      raiseException(6); // not recognised in virtual-8086 mode
      break;
    }
    uint16_t selector = readModRM16(modrm);
    bool isRealMode = !(m_cpu.getCR(0) & 1) || (m_cpu.getEFLAGS() & 0x00020000);
    if (isRealMode || selector == 0) {
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_ZERO);
    } else {
      uint32_t tableBase =
          (selector & 0x04) ? m_cpu.getLDTR().base : m_cpu.getGDTR().base;
      uint16_t tableLimit =
          (selector & 0x04) ? m_cpu.getLDTR().limit : m_cpu.getGDTR().limit;
      uint16_t index = selector & ~7;
      if (index > tableLimit) {
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_ZERO);
      } else {
        uint32_t entryAddr = tableBase + index;
        uint32_t high = m_memory.lread32(entryAddr + 4);
        uint8_t access = (high >> 8) & 0xFF;
        // Check descriptor type validity per Intel spec:
        // For non-system descriptors (S=1, bit 12 of access): always valid
        // For system descriptors (S=0): only LDT(2), TSS(1,3,9,11),
        //   call gate(4,12), task gate(5) are valid
        // Also check DPL >= max(CPL, RPL)
        bool sysFlag = (access & 0x10) != 0; // S bit
        uint8_t type4 = access & 0x0F;
        bool typeOk = sysFlag; // Non-system (code/data) always ok
        if (!sysFlag) {
          // System descriptor — only certain types valid for LAR
          typeOk = (type4 == 1 || type4 == 2 || type4 == 3 ||
                    type4 == 4 || type4 == 5 || type4 == 9 ||
                    type4 == 11 || type4 == 12);
        }
        if (access == 0 || !typeOk) {
          // Zero access = empty descriptor slot, or invalid system type
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_ZERO);
        } else {
          uint32_t ar = high & 0x00FFFF00;
          if (m_hasPrefix66)
            m_cpu.setReg32(modrm.reg, ar);
          else
            m_cpu.setReg16(modrm.reg, static_cast<uint16_t>(ar));
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_ZERO);
        }
      }
    }
    break;
  }
  case 0x03: { // LSL r, r/m
    ModRM modrm = decodeModRM(fetch8());
    if ((m_cpu.getEFLAGSNonArith() & eflags::kVM) && m_cpu.nativeProtection()) {
      raiseException(6); // not recognised in virtual-8086 mode
      break;
    }
    uint16_t selector = readModRM16(modrm);
    bool isRealMode = !(m_cpu.getCR(0) & 1) || (m_cpu.getEFLAGS() & 0x00020000);
    if (isRealMode || selector == 0) {
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_ZERO);
    } else {
      uint32_t tableBase =
          (selector & 0x04) ? m_cpu.getLDTR().base : m_cpu.getGDTR().base;
      uint16_t tableLimit =
          (selector & 0x04) ? m_cpu.getLDTR().limit : m_cpu.getGDTR().limit;
      uint16_t index = selector & ~7;
      if (index > tableLimit) {
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_ZERO);
      } else {
        uint32_t entryAddr = tableBase + index;
        uint32_t low = m_memory.lread32(entryAddr);
        uint32_t high = m_memory.lread32(entryAddr + 4);
        uint8_t access = (high >> 8) & 0xFF;
        bool sysFlag = (access & 0x10) != 0;
        uint8_t type4 = access & 0x0F;
        bool typeOk = sysFlag;
        if (!sysFlag) {
          typeOk = (type4 == 1 || type4 == 2 || type4 == 3 ||
                    type4 == 9 || type4 == 11);
        }
        if (access == 0 || !typeOk) {
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_ZERO);
        } else {
          uint32_t limit = (low & 0xFFFF) | (high & 0x000F0000);
          if (high & 0x00800000)
            limit = (limit << 12) | 0xFFF;
          if (m_hasPrefix66)
            m_cpu.setReg32(modrm.reg, limit);
          else
            m_cpu.setReg16(modrm.reg, static_cast<uint16_t>(limit));
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_ZERO);
        }
      }
    }
    break;
  }
  case 0x08: // INVD   – invalidate caches (no-op)
  case 0x09: // WBINVD – write back and invalidate caches (no-op)
    if (requireFeature(feature::k486))
      requireCPL0();
    break;
  case 0x0B: // UD2  – intentional #UD
    m_cpu.setEIP(m_instrStartEIP); // #UD reports the faulting instruction
    triggerInterrupt(6);
    break;
  case 0x06: // CLTS: clears CR0.TS (set by every task switch)
    if (requireCPL0())
      m_cpu.setCR(0, m_cpu.getCR(0) & ~0x8u);
    break;
  case 0x20: { // MOV rd, CRn
    ModRM modrm = decodeModRM(fetch8());
    const uint8_t cr = modrm.reg;
    if (cr == 1 || cr > 4 || (cr == 4 && !m_cpu.hasFeature(feature::kCr4))) {
      raiseException(6);
      break;
    }
    if (m_cpu.nativeProtection() && currentCPL() > 0) {
      raiseException(13, 0);
      break;
    }
    m_cpu.setReg32(modrm.rm, m_cpu.getCR(cr));
    break;
  }
  case 0x21: { // MOV rd, DRn
    ModRM modrm = decodeModRM(fetch8());
    uint8_t dr = modrm.reg;
    if (!debugRegisterAccess(dr))
      break;
    m_cpu.setReg32(modrm.rm, readDebugRegister(dr));
    break;
  }
  case 0x22: { // MOV CRn, rd
    ModRM modrm = decodeModRM(fetch8());
    uint32_t val = m_cpu.getReg32(modrm.rm);
    LOG_DEBUG("[CPU] MOV CR", (int)modrm.reg, " = ", std::hex, val);
    const CpuModel &model = m_cpu.model();
    if (modrm.reg == 1 || modrm.reg > 4 ||
        (modrm.reg == 4 && !m_cpu.hasFeature(feature::kCr4))) {
      raiseException(6);
      break;
    }
    if (m_cpu.nativeProtection() && currentCPL() > 0) {
      raiseException(13, 0);
      break;
    }
    if (modrm.reg == 0) {
      // Bits the model lacks are ignored; ET is hardwired on the 486+.
      // PG without PE and NW without CD are invalid combinations.
      constexpr uint32_t kPE = 1u, kPG = 0x80000000u, kNW = 0x20000000u,
                         kCD = 0x40000000u;
      val = (val & model.cr0Mask) | model.cr0Fixed;
      if (((val & kPG) && !(val & kPE)) || ((val & kNW) && !(val & kCD))) {
        raiseException(13, 0);
        break;
      }
    } else if (modrm.reg == 4 && (val & ~model.cr4Mask)) {
      raiseException(13, 0); // reserved or unemulated (VME/PVI) CR4 bit
      break;
    }
    const bool enteringPM = modrm.reg == 0 && (val & 1) && !(m_cpu.getCR(0) & 1);
    m_cpu.setCR(modrm.reg, val);
    if (enteringPM)
      m_cpu.setNativeProtection(true); // the guest owns protected mode
    break;
  }
  case 0x23: { // MOV DRn, rd
    ModRM modrm = decodeModRM(fetch8());
    uint8_t dr = modrm.reg;
    if (!debugRegisterAccess(dr))
      break;
    writeDebugRegister(dr, m_cpu.getReg32(modrm.rm));
    break;
  }
  case 0x30: { // WRMSR
    if (!requireFeature(feature::kMsr))
      break;
    if (m_cpu.nativeProtection() && currentCPL() > 0) {
      raiseException(13, 0);
      break;
    }
    const uint64_t value =
        (static_cast<uint64_t>(m_cpu.getReg32(EDX)) << 32) |
        m_cpu.getReg32(EAX);
    if (!writeMSR(m_cpu.getReg32(ECX), value))
      raiseException(13, 0);
    break;
  }
  case 0x31: { // RDTSC
    if (!requireFeature(feature::kTsc))
      break;
    if ((m_cpu.getCR(4) & 0x4u) && currentCPL() > 0) { // CR4.TSD
      raiseException(13, 0);
      break;
    }
    const uint64_t tsc = m_cpu.readTSC();
    m_cpu.setReg32(EAX, static_cast<uint32_t>(tsc));
    m_cpu.setReg32(EDX, static_cast<uint32_t>(tsc >> 32));
    break;
  }
  case 0x32: { // RDMSR
    if (!requireFeature(feature::kMsr))
      break;
    if (m_cpu.nativeProtection() && currentCPL() > 0) {
      raiseException(13, 0);
      break;
    }
    uint64_t value = 0;
    if (!readMSR(m_cpu.getReg32(ECX), value)) {
      raiseException(13, 0);
      break;
    }
    m_cpu.setReg32(EAX, static_cast<uint32_t>(value));
    m_cpu.setReg32(EDX, static_cast<uint32_t>(value >> 32));
    break;
  }
  case 0x80:
  case 0x81:
  case 0x82:
  case 0x83:
  case 0x84:
  case 0x85:
  case 0x86:
  case 0x87:
  case 0x88:
  case 0x89:
  case 0x8A:
  case 0x8B:
  case 0x8C:
  case 0x8D:
  case 0x8E:
  case 0x8F: { // Jcc rel16/32
    uint32_t rel = m_hasPrefix66 ? fetch32() : fetch16();
    if (checkCondition(opcode)) {
      if (m_hasPrefix66)
        m_cpu.setEIP(m_cpu.getEIP() + rel);
      else
        m_cpu.setEIP(static_cast<uint16_t>(m_cpu.getEIP() + rel));
    }
    break;
  }

  case 0x40:
  case 0x41:
  case 0x42:
  case 0x43:
  case 0x44:
  case 0x45:
  case 0x46:
  case 0x47:
  case 0x48:
  case 0x49:
  case 0x4A:
  case 0x4B:
  case 0x4C:
  case 0x4D:
  case 0x4E:
  case 0x4F: { // CMOVcc r16/32, r/m16/32
    if (!requireFeature(feature::kCmov))
      break;
    ModRM modrm = decodeModRM(fetch8());
    if (checkCondition(opcode)) {
      if (m_hasPrefix66)
        m_cpu.setReg32(modrm.reg, readModRM32(modrm));
      else
        m_cpu.setReg16(modrm.reg, readModRM16(modrm));
    } else {
      // Condition false: still consume the operand but don't write
      if (m_hasPrefix66)
        readModRM32(modrm);
      else
        readModRM16(modrm);
    }
    break;
  }

  case 0x90:
  case 0x91:
  case 0x92:
  case 0x93:
  case 0x94:
  case 0x95:
  case 0x96:
  case 0x97:
  case 0x98:
  case 0x99:
  case 0x9A:
  case 0x9B:
  case 0x9C:
  case 0x9D:
  case 0x9E:
  case 0x9F: { // SETcc rm8
    ModRM modrm = decodeModRM(fetch8());
    writeModRM8(modrm, checkCondition(opcode) ? 1 : 0);
    break;
  }

  // PUSH/POP FS (0F A0/A1) and GS (0F A8/A9)
  case 0xA0: // PUSH FS
    if (m_hasPrefix66)
      m_cpu.push32(m_cpu.getSegReg(FS));
    else
      m_cpu.push16(m_cpu.getSegReg(FS));
    break;
  case 0xA1: // POP FS
    if (m_hasPrefix66)
      loadSegment(FS, m_cpu.pop32() & 0xFFFF);
    else
      loadSegment(FS, m_cpu.pop16());
    break;
  case 0xA8: // PUSH GS
    if (m_hasPrefix66)
      m_cpu.push32(m_cpu.getSegReg(GS));
    else
      m_cpu.push16(m_cpu.getSegReg(GS));
    break;
  case 0xA9: // POP GS
    if (m_hasPrefix66)
      loadSegment(GS, m_cpu.pop32() & 0xFFFF);
    else
      loadSegment(GS, m_cpu.pop16());
    break;

  case 0xA3: { // BT r/m, r
    ModRM modrm = decodeModRM(fetch8());
    if (m_hasPrefix66) {
      uint8_t bit = m_cpu.getReg32(modrm.reg) & 0x1F;
      uint32_t val = readModRM32(modrm);
      if ((val >> bit) & 1)
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_CARRY);
      else
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_CARRY);
    } else {
      uint8_t bit = m_cpu.getReg16(modrm.reg) & 0x0F;
      uint16_t val = readModRM16(modrm);
      if ((val >> bit) & 1)
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_CARRY);
      else
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_CARRY);
    }
    break;
  }
  case 0xAB: { // BTS r/m, r
    ModRM modrm = decodeModRM(fetch8());
    if (m_hasPrefix66) {
      uint8_t bit = m_cpu.getReg32(modrm.reg) & 0x1F;
      uint32_t val = readModRM32(modrm);
      if ((val >> bit) & 1)
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_CARRY);
      else
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_CARRY);
      writeModRM32(modrm, val | (1u << bit));
    } else {
      uint8_t bit = m_cpu.getReg16(modrm.reg) & 0x0F;
      uint16_t val = readModRM16(modrm);
      if ((val >> bit) & 1)
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_CARRY);
      else
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_CARRY);
      writeModRM16(modrm, val | static_cast<uint16_t>(1u << bit));
    }
    break;
  }
  case 0xB3: { // BTR r/m, r
    ModRM modrm = decodeModRM(fetch8());
    if (m_hasPrefix66) {
      uint8_t bit = m_cpu.getReg32(modrm.reg) & 0x1F;
      uint32_t val = readModRM32(modrm);
      if ((val >> bit) & 1)
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_CARRY);
      else
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_CARRY);
      writeModRM32(modrm, val & ~(1u << bit));
    } else {
      uint8_t bit = m_cpu.getReg16(modrm.reg) & 0x0F;
      uint16_t val = readModRM16(modrm);
      if ((val >> bit) & 1)
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_CARRY);
      else
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_CARRY);
      writeModRM16(modrm, val & ~static_cast<uint16_t>(1u << bit));
    }
    break;
  }
  case 0xBB: { // BTC r/m, r
    ModRM modrm = decodeModRM(fetch8());
    if (m_hasPrefix66) {
      uint8_t bit = m_cpu.getReg32(modrm.reg) & 0x1F;
      uint32_t val = readModRM32(modrm);
      if ((val >> bit) & 1)
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_CARRY);
      else
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_CARRY);
      writeModRM32(modrm, val ^ (1u << bit));
    } else {
      uint8_t bit = m_cpu.getReg16(modrm.reg) & 0x0F;
      uint16_t val = readModRM16(modrm);
      if ((val >> bit) & 1)
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_CARRY);
      else
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_CARRY);
      writeModRM16(modrm, val ^ static_cast<uint16_t>(1u << bit));
    }
    break;
  }
  case 0xBA: { // Group 8: BT/BTS/BTR/BTC r/m, imm8
    ModRM modrm = decodeModRM(fetch8());
    uint8_t imm = fetch8();
    if (m_hasPrefix66) {
      uint8_t bit = imm & 0x1F;
      uint32_t val = readModRM32(modrm);
      bool oldBit = (val >> bit) & 1;
      if (oldBit)
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_CARRY);
      else
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_CARRY);
      switch (modrm.reg) {
      case 4:
        break; // BT  – read only
      case 5:
        writeModRM32(modrm, val | (1u << bit));
        break; // BTS
      case 6:
        writeModRM32(modrm, val & ~(1u << bit));
        break; // BTR
      case 7:
        writeModRM32(modrm, val ^ (1u << bit));
        break; // BTC
      default:
        LOG_WARN("Group 8 (0x0F 0xBA) unknown sub-opcode ", (int)modrm.reg);
        break;
      }
    } else {
      uint8_t bit = imm & 0x0F;
      uint16_t val = readModRM16(modrm);
      bool oldBit = (val >> bit) & 1;
      if (oldBit)
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_CARRY);
      else
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_CARRY);
      switch (modrm.reg) {
      case 4:
        break; // BT  – read only
      case 5:
        writeModRM16(modrm, val | static_cast<uint16_t>(1u << bit));
        break; // BTS
      case 6:
        writeModRM16(modrm, val & ~static_cast<uint16_t>(1u << bit));
        break; // BTR
      case 7:
        writeModRM16(modrm, val ^ static_cast<uint16_t>(1u << bit));
        break; // BTC
      default:
        LOG_WARN("Group 8 (0x0F 0xBA) unknown sub-opcode ", (int)modrm.reg);
        break;
      }
    }
    break;
  }

  case 0xA4:   // SHLD r/m, r, imm8
  case 0xA5:   // SHLD r/m, r, CL
  case 0xAC:   // SHRD r/m, r, imm8
  case 0xAD: { // SHRD r/m, r, CL
    ModRM modrm = decodeModRM(fetch8());
    // Resolve the effective address before fetching the immediate count
    if (modrm.mod != 3) {
      if (m_hasPrefix67)
        getEffectiveAddress32(modrm);
      else
        getEffectiveAddress16(modrm);
    }
    const bool right = (opcode & 0x08) != 0;
    const uint8_t count =
        ((opcode & 1) ? m_cpu.getReg8(CL) : fetch8()) & 0x1F;
    if (count == 0)
      break; // no operation, flags unchanged
    const bool op32 = m_hasPrefix66;
    const unsigned bits = op32 ? 32 : 16;
    const uint64_t mask = op32 ? 0xFFFFFFFFull : 0xFFFFull;
    const uint64_t dst = op32 ? readModRM32(modrm) : readModRM16(modrm);
    const uint64_t src = (op32 ? m_cpu.getReg32(modrm.reg)
                               : m_cpu.getReg16(modrm.reg)) & mask;
    uint64_t result;
    bool cf;
    if (op32) {
      if (!right) {
        const uint64_t wide = (dst << 32) | src; // dst:src
        result = (wide << count) >> 32;
        cf = (dst >> (32 - count)) & 1;
      } else {
        const uint64_t wide = (src << 32) | dst; // src:dst
        result = wide >> count;
        cf = (dst >> (count - 1)) & 1;
      }
    } else {
      // 16-bit: counts 17..31 are architecturally undefined; like Intel
      // CPUs, keep shifting through a dst:src:dst (src:dst:src) pattern.
      if (!right) {
        const uint64_t wide = (dst << 32) | (src << 16) | dst;
        result = (wide << count) >> 32;
        cf = ((wide << count) >> 48) & 1;
      } else {
        const uint64_t wide = (src << 32) | (src << 16) | dst;
        result = wide >> count;
        cf = (wide >> (count - 1)) & 1;
      }
    }
    result &= mask;
    if (op32)
      writeModRM32(modrm, static_cast<uint32_t>(result));
    else
      writeModRM16(modrm, static_cast<uint16_t>(result));

    const uint64_t signBit = 1ull << (bits - 1);
    uint32_t flags = m_cpu.getEFLAGS() & ~(FLAG_CARRY | FLAG_ZERO | FLAG_SIGN |
                                           FLAG_PARITY | FLAG_OVERFLOW);
    if (cf)
      flags |= FLAG_CARRY;
    if (result == 0)
      flags |= FLAG_ZERO;
    if (result & signBit)
      flags |= FLAG_SIGN;
    if (!(std::popcount(static_cast<uint8_t>(result)) & 1))
      flags |= FLAG_PARITY;
    // OF (defined for 1-bit shifts): set when the sign bit changed
    if (((result ^ dst) & signBit) != 0)
      flags |= FLAG_OVERFLOW;
    m_cpu.setEFLAGS(flags);
    break;
  }
  case 0xC0:   // XADD r/m8, r8
  case 0xC1: { // XADD r/m16/32, r16/32
    if (!requireFeature(feature::k486))
      break;
    ModRM modrm = decodeModRM(fetch8());
    const int size = (opcode == 0xC0) ? 8 : (m_hasPrefix66 ? 32 : 16);
    uint32_t dest = size == 8    ? readModRM8(modrm)
                    : size == 16 ? readModRM16(modrm)
                                 : readModRM32(modrm);
    uint32_t src = size == 8    ? m_cpu.getReg8(modrm.reg)
                   : size == 16 ? m_cpu.getReg16(modrm.reg)
                                : m_cpu.getReg32(modrm.reg);
    uint32_t sum = aluOp(0, dest, src, size);
    if (size == 8) {
      m_cpu.setReg8(modrm.reg, static_cast<uint8_t>(dest));
      writeModRM8(modrm, static_cast<uint8_t>(sum));
    } else if (size == 16) {
      m_cpu.setReg16(modrm.reg, static_cast<uint16_t>(dest));
      writeModRM16(modrm, static_cast<uint16_t>(sum));
    } else {
      m_cpu.setReg32(modrm.reg, dest);
      writeModRM32(modrm, sum);
    }
    break;
  }
  case 0xB0:   // CMPXCHG r/m8, r8
  case 0xB1: { // CMPXCHG r/m16/32, r16/32
    if (!requireFeature(feature::k486))
      break;
    ModRM modrm = decodeModRM(fetch8());
    const int size = (opcode == 0xB0) ? 8 : (m_hasPrefix66 ? 32 : 16);
    uint32_t dest = size == 8    ? readModRM8(modrm)
                    : size == 16 ? readModRM16(modrm)
                                 : readModRM32(modrm);
    uint32_t acc = size == 8    ? m_cpu.getReg8(AL)
                   : size == 16 ? m_cpu.getReg16(AX)
                                : m_cpu.getReg32(EAX);
    aluOp(7, acc, dest, size); // flags as CMP accumulator, dest
    if (m_cpu.getEFLAGS() & FLAG_ZERO) {
      uint32_t src = size == 8    ? m_cpu.getReg8(modrm.reg)
                     : size == 16 ? m_cpu.getReg16(modrm.reg)
                                  : m_cpu.getReg32(modrm.reg);
      if (size == 8)
        writeModRM8(modrm, static_cast<uint8_t>(src));
      else if (size == 16)
        writeModRM16(modrm, static_cast<uint16_t>(src));
      else
        writeModRM32(modrm, src);
    } else if (size == 8) {
      m_cpu.setReg8(AL, static_cast<uint8_t>(dest));
    } else if (size == 16) {
      m_cpu.setReg16(AX, static_cast<uint16_t>(dest));
    } else {
      m_cpu.setReg32(EAX, dest);
    }
    break;
  }
  case 0xC7: { // Group 9: CMPXCHG8B m64 (/1)
    if (!requireFeature(feature::kCx8))
      break;
    ModRM modrm = decodeModRM(fetch8());
    if (modrm.reg != 1 || modrm.mod == 3) {
      m_cpu.setEIP(m_instrStartEIP); // #UD reports the faulting instruction
      triggerInterrupt(6);
      break;
    }
    uint32_t addr = m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                  : getEffectiveAddress16(modrm);
    uint32_t lo = m_memory.lread32(addr);
    uint32_t hi = m_memory.lread32(addr + 4);
    if (lo == m_cpu.getReg32(EAX) && hi == m_cpu.getReg32(EDX)) {
      m_memory.lwrite32(addr, m_cpu.getReg32(EBX));
      m_memory.lwrite32(addr + 4, m_cpu.getReg32(ECX));
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_ZERO);
    } else {
      m_cpu.setReg32(EAX, lo);
      m_cpu.setReg32(EDX, hi);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_ZERO);
    }
    break;
  }
  case 0xBC:   // BSF r16/32, r/m16/32
  case 0xBD: { // BSR r16/32, r/m16/32
    ModRM modrm = decodeModRM(fetch8());
    const bool op32 = m_hasPrefix66;
    uint32_t val = op32 ? readModRM32(modrm) : readModRM16(modrm);
    if (val == 0) {
      // Destination is left unchanged (as on real Intel/AMD CPUs)
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | FLAG_ZERO);
    } else {
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~FLAG_ZERO);
      uint32_t idx = (opcode == 0xBC)
                         ? static_cast<uint32_t>(std::countr_zero(val))
                         : static_cast<uint32_t>(31 - std::countl_zero(val));
      if (op32)
        m_cpu.setReg32(modrm.reg, idx);
      else
        m_cpu.setReg16(modrm.reg, static_cast<uint16_t>(idx));
    }
    break;
  }

  case 0xC8:
  case 0xC9:
  case 0xCA:
  case 0xCB:
  case 0xCC:
  case 0xCD:
  case 0xCE:
  case 0xCF: { // BSWAP r32
    if (!requireFeature(feature::k486))
      break;
    const uint8_t reg = opcode & 0x07;
    const uint32_t value = m_cpu.getReg32(reg);
    const uint32_t swapped = ((value & 0x000000FFu) << 24) |
                             ((value & 0x0000FF00u) << 8) |
                             ((value & 0x00FF0000u) >> 8) |
                             ((value & 0xFF000000u) >> 24);
    m_cpu.setReg32(reg, swapped);
    break;
  }

  case 0xB2: { // LSS r16/32, m16:16
    ModRM modrm = decodeModRM(fetch8());
    uint32_t addr = m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                  : getEffectiveAddress16(modrm);
    if (m_hasPrefix66) {
      uint32_t newOff = m_memory.lread32(addr);
      uint16_t newSel = m_memory.lread16(addr + 4);
      m_cpu.setReg32(modrm.reg, newOff);
      loadSegment(SS, newSel);
    } else {
      uint16_t newOff = m_memory.lread16(addr);
      uint16_t newSel = m_memory.lread16(addr + 2);
      m_cpu.setReg16(modrm.reg, newOff);
      loadSegment(SS, newSel);
    }
    m_cpu.beginInterruptShadow();
    break;
  }
  case 0xB4: { // LFS r16/32, m16:16
    ModRM modrm = decodeModRM(fetch8());
    uint32_t addr = m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                  : getEffectiveAddress16(modrm);
    if (m_hasPrefix66) {
      m_cpu.setReg32(modrm.reg, m_memory.lread32(addr));
      loadSegment(FS, m_memory.lread16(addr + 4));
    } else {
      m_cpu.setReg16(modrm.reg, m_memory.lread16(addr));
      loadSegment(FS, m_memory.lread16(addr + 2));
    }
    break;
  }
  case 0xB5: { // LGS r16/32, m16:16
    ModRM modrm = decodeModRM(fetch8());
    uint32_t addr = m_hasPrefix67 ? getEffectiveAddress32(modrm)
                                  : getEffectiveAddress16(modrm);
    if (m_hasPrefix66) {
      m_cpu.setReg32(modrm.reg, m_memory.lread32(addr));
      loadSegment(GS, m_memory.lread16(addr + 4));
    } else {
      m_cpu.setReg16(modrm.reg, m_memory.lread16(addr));
      loadSegment(GS, m_memory.lread16(addr + 2));
    }
    break;
  }

  case 0xAF: { // IMUL r16/32, rm16/32
    ModRM modrm = decodeModRM(fetch8());
    if (m_hasPrefix66) {
      int64_t res = static_cast<int64_t>(
                        static_cast<int32_t>(m_cpu.getReg32(modrm.reg))) *
                    static_cast<int32_t>(readModRM32(modrm));
      m_cpu.setReg32(modrm.reg, static_cast<uint32_t>(res));
      setMulOverflow(res != static_cast<int32_t>(res));
    } else {
      int32_t res = static_cast<int32_t>(
                        static_cast<int16_t>(m_cpu.getReg16(modrm.reg))) *
                    static_cast<int16_t>(readModRM16(modrm));
      m_cpu.setReg16(modrm.reg, static_cast<uint16_t>(res));
      setMulOverflow(res != static_cast<int16_t>(res));
    }
    break;
  }

  case 0xB6: { // MOVZX r16/32, rm8
    ModRM modrm = decodeModRM(fetch8());
    if (m_hasPrefix66)
      m_cpu.setReg32(modrm.reg, readModRM8(modrm));
    else
      m_cpu.setReg16(modrm.reg, readModRM8(modrm));
    break;
  }
  case 0xB7: { // MOVZX r32, rm16
    ModRM modrm = decodeModRM(fetch8());
    if (m_hasPrefix66)
      m_cpu.setReg32(modrm.reg, readModRM16(modrm));
    else // 16-bit operand size: a plain 16-bit move
      m_cpu.setReg16(modrm.reg, readModRM16(modrm));
    break;
  }
  case 0xBE: { // MOVSX r16/32, rm8
    ModRM modrm = decodeModRM(fetch8());
    int8_t val = static_cast<int8_t>(readModRM8(modrm));
    if (m_hasPrefix66)
      m_cpu.setReg32(modrm.reg,
                     static_cast<uint32_t>(static_cast<int32_t>(val)));
    else
      m_cpu.setReg16(modrm.reg,
                     static_cast<uint16_t>(static_cast<int16_t>(val)));
    break;
  }
  case 0xBF: { // MOVSX r32, rm16
    ModRM modrm = decodeModRM(fetch8());
    int16_t val = static_cast<int16_t>(readModRM16(modrm));
    if (m_hasPrefix66)
      m_cpu.setReg32(modrm.reg,
                     static_cast<uint32_t>(static_cast<int32_t>(val)));
    else // 16-bit operand size: a plain 16-bit move
      m_cpu.setReg16(modrm.reg, static_cast<uint16_t>(val));
    break;
  }

  case 0xFF: { // HLE Interrupt Trap (0x0F 0xFF <vector>)
    uint8_t vector = fetch8();
    LOG_DEBUG("HLE Intercept: INT 0x", std::hex, (int)vector);
    m_segBase[SS] = m_cpu.getSegBase(SS);
    uint32_t ssBase = m_segBase[SS];
    uint32_t currentESP = m_cpu.is32BitStack() ? m_cpu.getReg32(ESP) : m_cpu.getReg16(SP);
    uint32_t preCurPhys = ssBase + currentESP;

    auto hfPeek = m_cpu.peekHLEFrameForVector(vector);
    bool hasTrackedFrame = (hfPeek.framePhysAddr != 0);
    bool isChainCall = true;

    if (hasTrackedFrame) {
      isChainCall = (preCurPhys != hfPeek.framePhysAddr);
    }

    // Capture flags at trap entry before any handlers may modify them
    uint32_t entryFlags = m_cpu.getEFLAGS();
    const uint32_t entryPE = m_cpu.getCR(0) & 1;
    bool handled = false;

    // First try DOS, then BIOS
    if (m_dos.handleInterrupt(vector))
      handled = true;
    else if (m_bios.handleInterrupt(vector))
      handled = true;

    if (handled) {
      if (m_dos.isParentRestored()) {
        m_dos.clearParentRestored();
        loadSegment(CS, m_cpu.getSegReg(CS));
        loadSegment(SS, m_cpu.getSegReg(SS));
        loadSegment(DS, m_cpu.getSegReg(DS));
        loadSegment(ES, m_cpu.getSegReg(ES));
        loadSegment(FS, m_cpu.getSegReg(FS));
        loadSegment(GS, m_cpu.getSegReg(GS));
        break;
      }
      if (vector == 0x21 && m_dos.isExecTriggered()) {
        m_dos.clearExecTriggered();
        loadSegment(CS, m_cpu.getSegReg(CS));
        loadSegment(SS, m_cpu.getSegReg(SS));
        loadSegment(DS, m_cpu.getSegReg(DS));
        loadSegment(ES, m_cpu.getSegReg(ES));
        loadSegment(FS, m_cpu.getSegReg(FS));
        loadSegment(GS, m_cpu.getSegReg(GS));
        break;
      }
      // Vector 0xE1 = DPMI entry point (reached via CALL FAR, not INT).
      // Vector 0xE2 = DPMI raw switch PM→RM (reached via JMP FAR).
      // Vector 0xE3 = DPMI raw switch RM→PM (reached via JMP FAR).
      // Handlers already set CS:EIP and mode state — no IRET simulation.
      // Sync InstructionDecoder's segment base cache.
      if (hw::BIOS::isCallStyleTrap(vector)) {
        // VBE PM entry points: continue with the RET that follows the trap
        break;
      }
      if (vector == 0xE1 || vector == 0xE2 || vector == 0xE3) {
        loadSegment(CS, m_cpu.getSegReg(CS));
        loadSegment(SS, m_cpu.getSegReg(SS));
        loadSegment(DS, m_cpu.getSegReg(DS));
        loadSegment(ES, m_cpu.getSegReg(ES));
        loadSegment(FS, m_cpu.getSegReg(FS));
        loadSegment(GS, m_cpu.getSegReg(GS));
        break;
      }
      if ((m_cpu.getCR(0) & 1) != entryPE) {
        // The service switched modes (VCPI DE0Ch from real mode): it set
        // CS:EIP and the segment registers itself, and the interrupt
        // frame is abandoned like on a V86 VCPI server.
        m_cpu.popHLEFrameForVector(vector);
        syncSegments();
        break;
      }
    }

    // Two cases for returning from the HLE trap:
    // (A) Direct dispatch — triggerInterrupt dispatched directly to our
    //     stub. Pre-handler SP matches the stored HLE frame. Pop the frame
    //     and IRET to the original caller.
    // (B) Chain call — a hooked handler (e.g. DOS/4GW thunk) chained
    //     to our stub via PUSHF+CALL FAR. Pre-handler SP does NOT match
    //     the stored HLE frame. Do inline IRET from the current stack
    //     to return to the chain caller (thunk).
    if (!hasTrackedFrame) {
      isChainCall = true;
    }

    auto hleReturnFlagMask = [&](bool wasHandled) -> uint32_t {
      const bool isHardwareVector =
          (vector >= 0x08 && vector <= 0x0F) ||
          (vector >= 0x70 && vector <= 0x77);
      if (vector == 0x31)
        return FLAG_CARRY;
      if (!wasHandled || isHardwareVector)
        return 0;
      return FLAG_CARRY | FLAG_ZERO | FLAG_SIGN | FLAG_OVERFLOW |
             FLAG_AUX | FLAG_PARITY;
    };

    if (isChainCall) {
      bool chainIs32 = m_hasPrefix66;

      if (m_cpu.getCR(0) & 1) { // Protected mode
        auto scoreFrame = [&](uint16_t cs, uint32_t ip, uint32_t flags, bool expect32) -> int {
          if ((cs & ~7) == 0) return -100;
          uint32_t tbl = (cs & 0x04) ? m_cpu.getLDTR().base : m_cpu.getGDTR().base;
          uint32_t dLow = m_memory.lread32(tbl + (cs & ~7));
          uint32_t dHigh = m_memory.lread32(tbl + (cs & ~7) + 4);
          Descriptor d = decodeDescriptor(dLow, dHigh);
          if (d.isSystem || !(d.type & 0x08) || !d.isPresent) return -100;
          
          int score = 100;
          uint32_t limit = d.limit;
          if (ip > limit && limit > 0) return -200;
          else score += 50;
          
          if (d.is32Bit == expect32) score += 20;
          if ((flags & 0x2A) == 0x02) score += 10;
          return score;
        };

        uint16_t cs16 = m_memory.lread16(ssBase + currentESP + 2);
        uint16_t flags16 = m_memory.lread16(ssBase + currentESP + 4);
        uint32_t ip16 = m_memory.lread16(ssBase + currentESP);

        uint16_t cs32 = m_memory.lread16(ssBase + currentESP + 4);
        uint32_t flags32 = m_memory.lread32(ssBase + currentESP + 8);
        uint32_t eip32 = m_memory.lread32(ssBase + currentESP);

        int score16 = scoreFrame(cs16, ip16, flags16, false);
        int score32 = scoreFrame(cs32, eip32, flags32, true);

        if (score32 > score16 && score32 >= 0) {
          chainIs32 = true;
        } else if (score16 > score32 && score16 >= 0) {
          chainIs32 = false;
        } else if (score16 >= 0 && score32 >= 0 && score16 == score32) {
          chainIs32 = true;
        }
      }

      // Capture flags *after* handlers ran so handlers can set CF/other bits
      uint32_t afterFlags = m_cpu.getEFLAGS();
      uint32_t mask = hleReturnFlagMask(handled);

      if (chainIs32) {
        uint32_t newEip = m_memory.lread32(ssBase + currentESP);
        uint16_t newCs = m_memory.lread32(ssBase + currentESP + 4) & 0xFFFF;
        uint32_t popFlags = m_memory.lread32(ssBase + currentESP + 8);
        // For INT 0x31: prefer handler-updated carry if the handler set it;
        // otherwise preserve the caller's carry (entryFlags). For other
        // vectors, use the flags after handlers ran so handler changes are
        // preserved.
        uint32_t mergeSource32;
        // A handled service reports its result in the flags it set (DPMI

        // INT 31h clears CF on success even if the caller entered with

        // CF=1); an unhandled vector keeps the caller's flags.

        mergeSource32 = handled ? afterFlags : entryFlags;
        popFlags = (popFlags & ~mask) | (mergeSource32 & mask);
        m_cpu.setEFLAGS(popFlags);
        loadSegment(CS, newCs);
        m_cpu.setEIP(newEip);
        if (m_cpu.is32BitStack()) {
          m_cpu.setReg32(ESP, currentESP + 12);
        } else {
          m_cpu.setReg16(SP, static_cast<uint16_t>(currentESP + 12));
        }
      } else {
        uint16_t newIp = m_memory.lread16(ssBase + currentESP);
        uint16_t newCs = m_memory.lread16(ssBase + currentESP + 2);
        uint16_t popFlags16 = m_memory.lread16(ssBase + currentESP + 4);
        uint16_t mask16 = static_cast<uint16_t>(mask);
        uint32_t mergeSource32_for16;
        // A handled service reports its result in the flags it set (DPMI

        // INT 31h clears CF on success even if the caller entered with

        // CF=1); an unhandled vector keeps the caller's flags.

        mergeSource32_for16 = handled ? afterFlags : entryFlags;
        uint16_t mergeSource16 = static_cast<uint16_t>(mergeSource32_for16);
        popFlags16 = (popFlags16 & ~mask16) | (mergeSource16 & mask16);
        uint32_t merged16 = (mergeSource32_for16 & 0xFFFF0000) | popFlags16;
          if (vector == 0x21) {
            LOG_DEBUG("HLE return16: vec=0x21 newIp=0x", std::hex, newIp,
                     " newCs=0x", newCs, " popFlags16=0x", popFlags16,
                     " merged16=0x", merged16, " preSP=0x", currentESP);
          }
        m_cpu.setEFLAGS(merged16);
          if (vector == 0x21) {
            LOG_DEBUG("HLE setEFLAGS after: vec=0x21 curEFLAGS=0x", std::hex, m_cpu.getEFLAGS());
          }
        loadSegment(CS, newCs);
        m_cpu.setEIP(newIp);
        if (m_cpu.is32BitStack())
          m_cpu.setReg32(ESP, currentESP + 6);
        else
          m_cpu.setReg16(SP, static_cast<uint16_t>(currentESP + 6));
      }

        if (handled && hasTrackedFrame) {
          bool popped = m_cpu.popHLEFrameByPhysAddr(hfPeek.framePhysAddr);
          LOG_DEBUG("HLE popByPhys: vec=0x", std::hex, (int)vector,
                    " phys=0x", hfPeek.framePhysAddr,
                    " popped=", popped ? 1 : 0,
                    " newHleSize=", m_cpu.hleStackSize());
        }
    } else {
      // For unhandled hardware IRQ vectors dispatched to the default
      // IVT stub, send EOI so the PIC doesn't stall.  Guest-hooked
      // vectors send EOI in their own ISR.
      if (!handled) {
        bool isHwIrq = (vector >= 0x08 && vector <= 0x0F) ||
                       (vector >= 0x70 && vector <= 0x77);
        if (isHwIrq) {
          m_bios.sendEOI(vector);
        }
      }
      auto hf = m_cpu.popHLEFrameForVector(vector);
      LOG_DEBUG("HLE popForVector: vec=0x", std::hex, (int)vector,
            " returnedPhys=0x", hf.framePhysAddr,
            " hfSP=0x", hf.frameSP,
            " hfIs32=", hf.is32 ? 1 : 0,
            " hfStackIs32=", hf.stackIs32 ? 1 : 0,
            " newHleSize=", m_cpu.hleStackSize());

      if (hf.framePhysAddr != 0) {
        uint32_t frameAddr = hf.framePhysAddr;
        uint32_t afterFlags = m_cpu.getEFLAGS();
        uint32_t mask = hleReturnFlagMask(handled);
        uint32_t returnFrameBytes =
            hf.returnFrameBytes ? hf.returnFrameBytes : (hf.is32 ? 12u : 6u);

        if (hf.is32) {
          uint32_t newEip = m_memory.lread32(frameAddr);
          uint16_t newCs = m_memory.lread32(frameAddr + 4) & 0xFFFF;
          uint32_t popFlags = m_memory.lread32(frameAddr + 8);
          uint32_t mergeSrc;
          // A handled service reports its result in the flags it set (DPMI

          // INT 31h clears CF on success even if the caller entered with

          // CF=1); an unhandled vector keeps the caller's flags.

          mergeSrc = handled ? afterFlags : entryFlags;
          popFlags = (popFlags & ~mask) | (mergeSrc & mask);
          m_cpu.setEFLAGS(popFlags);
          loadSegment(CS, newCs);
          m_cpu.setEIP(newEip);
          if (hf.stackIs32)
            m_cpu.setReg32(ESP, hf.frameSP + returnFrameBytes);
          else
            m_cpu.setReg16(SP,
                           static_cast<uint16_t>(hf.frameSP + returnFrameBytes));
        } else {
          uint16_t newIp = m_memory.lread16(frameAddr);
          uint16_t newCs = m_memory.lread16(frameAddr + 2);
          uint16_t popFlags = m_memory.lread16(frameAddr + 4);
          uint32_t mergeSrc32;
          // A handled service reports its result in the flags it set (DPMI

          // INT 31h clears CF on success even if the caller entered with

          // CF=1); an unhandled vector keeps the caller's flags.

          mergeSrc32 = handled ? afterFlags : entryFlags;
          uint16_t mergeSrc16 = static_cast<uint16_t>(mergeSrc32);
          popFlags = (static_cast<uint16_t>(popFlags) & static_cast<uint16_t>(~mask)) | (mergeSrc16 & static_cast<uint16_t>(mask));
          uint32_t merged = (mergeSrc32 & 0xFFFF0000) | popFlags;
          m_cpu.setEFLAGS(merged);
          loadSegment(CS, newCs);
          m_cpu.setEIP(newIp);
          m_cpu.setReg16(SP,
                         static_cast<uint16_t>(hf.frameSP + returnFrameBytes));
        }
      }
    }
    break;
  }

  case 0xA2: // CPUID
    if (requireFeature(feature::kCpuid))
      executeCPUID();
    break;

  default:
    LOG_WARN("0x0F 0x", std::hex, static_cast<int>(opcode),
             " not implemented. Generating #UD INT 6.");
    {
      static int s_udCount = 0;
      if (s_udCount < 1) {
        ++s_udCount;
        uint32_t csBase = m_cpu.getSegBase(CS);
        uint32_t physAddr = csBase + m_instrStartEIP;
        // Read CS descriptor from LDT
        uint16_t sel = m_cpu.getSegReg(CS);
        bool isLDT2 = (sel & 4) != 0;
        uint16_t idx2 = sel >> 3;
        uint32_t descAddr2 = isLDT2 ? m_cpu.getLDTR().base + idx2 * 8
                                     : m_cpu.getGDTR().base + idx2 * 8;
        uint32_t dLow2 = m_memory.lread32(descAddr2);
        uint32_t dHigh2 = m_memory.lread32(descAddr2 + 4);
        uint32_t descBase2 = (dLow2 >> 16) | ((dHigh2 & 0xFF) << 16) | (dHigh2 & 0xFF000000);
        LOG_ERROR("UD-DIAG: CS=0x", std::hex, sel,
                  " cached_base=0x", csBase,
                  " desc_base=0x", descBase2,
                  " EIP=0x", m_instrStartEIP);
        char buf2[256];
        int n2 = snprintf(buf2, sizeof(buf2), "  bytes @cached+EIP=0x%08X:", (unsigned)physAddr);
        for (int bi = 0; bi < 16; ++bi) {
          if ((size_t)n2 < sizeof(buf2)) {
            int ret = snprintf(buf2 + n2, sizeof(buf2) - n2, " %02X", m_memory.lread8(physAddr + bi));
            if (ret > 0) n2 += ret;
          }
        }
        LOG_ERROR(buf2);
        n2 = snprintf(buf2, sizeof(buf2), "  bytes @desc+EIP=0x%08X:", (unsigned)(descBase2 + m_instrStartEIP));
        for (int bi = 0; bi < 16; ++bi) {
          if ((size_t)n2 < sizeof(buf2)) {
            int ret = snprintf(buf2 + n2, sizeof(buf2) - n2, " %02X", m_memory.lread8(descBase2 + m_instrStartEIP + bi));
            if (ret > 0) n2 += ret;
          }
        }
        LOG_ERROR(buf2);
      }
    }
    // Generate Invalid Opcode Exception.
    // Rewind EIP to the start of the instruction (including any prefixes)
    // so the faulting address pushed on the stack is correct.
    m_cpu.setEIP(m_instrStartEIP);
    triggerInterrupt(6);
    break;
  }
}

void InstructionDecoder::triggerInterrupt(uint8_t vector) {
  ++m_interruptCount;
  if (m_cpu.nativeProtection()) {
    nativeInterrupt(vector, false, false, 0);
    return;
  }
  LOG_DEBUG("[CPU] INT 0x", std::hex, (int)vector,
            " CS:EIP=", m_cpu.getSegReg(CS), ":", m_cpu.getEIP(),
            " AX=", m_cpu.getReg16(EAX), " BX=", m_cpu.getReg16(EBX),
            " CX=", m_cpu.getReg16(ECX), " DX=", m_cpu.getReg16(EDX));

  if (vector == 0x06) {
    uint32_t pc = m_segBase[CS] + m_cpu.getEIP();
    LOG_ERROR("CRITICAL DUMP: INT 0x6 (Invalid Opcode) at CS:EIP=", std::hex, m_cpu.getSegReg(CS), ":", m_cpu.getEIP(),
              " Opcode bytes: ", (int)m_memory.lread8(pc), " ", (int)m_memory.lread8(pc + 1), " ", (int)m_memory.lread8(pc + 2));
    LOG_ERROR("STATE: CR0:", m_cpu.getCR(0), " EFLAGS:", m_cpu.getEFLAGS(),
              " EAX:", m_cpu.getReg32(EAX), " EBX:", m_cpu.getReg32(EBX),
              " ECX:", m_cpu.getReg32(ECX), " EDX:", m_cpu.getReg32(EDX),
              " ESP:", m_cpu.getReg32(ESP), " EBP:", m_cpu.getReg32(EBP),
              " ESI:", m_cpu.getReg32(ESI), " EDI:", m_cpu.getReg32(EDI),
              " CS:", m_cpu.getSegReg(CS), " (base: ", m_cpu.getSegBase(CS), ")",
              " DS:", m_cpu.getSegReg(DS), " (base: ", m_cpu.getSegBase(DS), ")");
  } else if (vector == 6 || vector == 8 || vector == 13 || vector == 14) {
    LOG_ERROR("CRITICAL DUMP: INT 0x", std::hex, (int)vector,
              " at CS:EIP=", m_cpu.getSegReg(CS), ":", m_cpu.getEIP());
    LOG_ERROR("STATE: CR0:", m_cpu.getCR(0), " EFLAGS:", m_cpu.getEFLAGS(),
              " EAX:", m_cpu.getReg32(EAX), " EBX:", m_cpu.getReg32(EBX),
              " ECX:", m_cpu.getReg32(ECX), " EDX:", m_cpu.getReg32(EDX),
              " ESP:", m_cpu.getReg32(ESP), " EBP:", m_cpu.getReg32(EBP),
              " ESI:", m_cpu.getReg32(ESI), " EDI:", m_cpu.getReg32(EDI),
              " CS:", m_cpu.getSegReg(CS), " (base: ", m_cpu.getSegBase(CS), ")",
              " DS:", m_cpu.getSegReg(DS), " (base: ", m_cpu.getSegBase(DS), ")",
              " ES:", m_cpu.getSegReg(ES), " (base: ", m_cpu.getSegBase(ES), ")",
              " SS:", m_cpu.getSegReg(SS), " (base: ", m_cpu.getSegBase(SS), ")",
              " FS:", m_cpu.getSegReg(FS), " (base: ", m_cpu.getSegBase(FS), ")",
              " GS:", m_cpu.getSegReg(GS), " (base: ", m_cpu.getSegBase(GS), ")");
  }
  if (vector == 0) {
    // Log the faulting address from the stack (if pushed) or current CS:IP
    LOG_WARN("INT 0 (DIV exception) at CS:IP=", std::hex, m_cpu.getSegReg(CS),
             ":", m_cpu.getEIP(), " AX=", m_cpu.getReg16(AX),
             " DX=", m_cpu.getReg16(DX), " CX=", m_cpu.getReg16(CX),
             " BX=", m_cpu.getReg16(BX));
  }
  uint16_t cs, ip;
  uint32_t eip32 = 0;
  bool use32 = false;

  uint16_t oldCs = m_cpu.getSegReg(CS);
  uint16_t oldSs = m_cpu.getSegReg(SS);
  uint32_t oldEsp = m_cpu.getReg32(ESP);
  uint8_t oldCpl = oldCs & 3;
  bool clearIFOnEntry = true;
  constexpr uint32_t clearTFMask = ~fador::cpu::FLAG_TRAP;

  if (m_cpu.getCR(0) & 1) {
    // Protected Mode IDT lookup
    uint32_t idtBase = m_cpu.getIDTR().base;
    uint32_t entryAddr = idtBase + vector * 8;
    uint32_t low = m_memory.lread32(entryAddr);
    uint32_t high = m_memory.lread32(entryAddr + 4);
    cs = (low >> 16) & 0xFFFF;
    eip32 = (low & 0xFFFF) | (high & 0xFFFF0000);

    // Gate type: bits 8-11 of high dword
    uint8_t type = (high >> 8) & 0x0F;
    use32 = (type & 0x08) != 0;
    bool isInterruptGate = (type & 0x01) == 0;

    LOG_DEBUG("PM INT 0x", std::hex, (int)vector, " IDT sel: 0x", cs,
              " off: 0x", eip32, " size: ", use32 ? 32 : 16, " type: 0x",
              (int)type);

    uint8_t newCpl = cs & 3;

    // Self-referential interrupt guard: if the interrupt fires from within
    // the DPMI thunk code (oldCs == IDT handler CS) and the vector is a
    // CPU exception (0-31), the thunk has entered its internal error/halt
    // path.  On real hardware the ring-0 DPMI host would catch these;
    // reflecting them back to the same handler creates infinite loops.
    if (oldCs == cs && vector < 32) {
      return;
    }

    // Privilege change check
    bool privChange = (newCpl < oldCpl) || (m_cpu.getEFLAGS() & 0x00020000);

    // HLE check: try handling the interrupt directly via HLE before
    // dispatching to a hooked IDT entry (thunk). This avoids the thunk
    // pushing onto its internal transfer stack, which would never get
    // popped because 0F FF IRET simulation bypasses the thunk's exit.
    //
    // Try HLE only if the IDT entry is unhooked (our original stub).
    // When DOS/4GW hooks vectors, it becomes the dispatcher and will
    // chain to our stubs when needed.
    bool isOrig = false;
    if (!(m_cpu.getEFLAGS() & 0x00020000)) {
      isOrig = m_bios.isOriginalIVT(vector, cs, eip32);
      if (isOrig) {
        if (m_dos.handleInterrupt(vector)) {
          if (m_dos.isParentRestored()) {
            m_dos.clearParentRestored();
            loadSegment(CS, m_cpu.getSegReg(CS));
            loadSegment(SS, m_cpu.getSegReg(SS));
            loadSegment(DS, m_cpu.getSegReg(DS));
            loadSegment(ES, m_cpu.getSegReg(ES));
            loadSegment(FS, m_cpu.getSegReg(FS));
            loadSegment(GS, m_cpu.getSegReg(GS));
          } else if (vector == 0x21 && m_dos.isExecTriggered()) {
            m_dos.clearExecTriggered();
            loadSegment(CS, m_cpu.getSegReg(CS));
            loadSegment(SS, m_cpu.getSegReg(SS));
            loadSegment(DS, m_cpu.getSegReg(DS));
            loadSegment(ES, m_cpu.getSegReg(ES));
            loadSegment(FS, m_cpu.getSegReg(FS));
            loadSegment(GS, m_cpu.getSegReg(GS));
          }
          return;
        }
        if (m_bios.handleInterrupt(vector)) {
          return;
        }
      }
    }

    m_cpu.pushHLEFrame(use32, vector);

    // Capture app-level PM vectors: when INT 31h is dispatched through a
    // hooked vector (DOS extender thunk) and AX=0205h, the app is setting
    // a PM interrupt handler. The DOS extender will intercept this and
    // never forward the original CX:EDX to the DPMI host. Capture them
    // here so we can invoke the app's handler from HLE.
    if (vector == 0x31 && m_cpu.getReg16(AX) == 0x0205) {
      uint8_t targetVec = m_cpu.getReg8(BL);
      uint16_t targetSel = m_cpu.getReg16(CX);
      uint32_t targetOff = m_cpu.getReg32(EDX);
#if 0 && FADOR_ENABLE_DEBUG_DIAGNOSTICS
      static int s_appVecLog = 0;
      if (s_appVecLog < 300) {
        ++s_appVecLog;
        LOG_INFO("APP-PM-VEC #", std::dec, s_appVecLog,
                 ": vec=0x", std::hex, static_cast<uint32_t>(targetVec),
                 " CX=", targetSel, " EDX=", targetOff,
                 " callerCS=", oldCs,
                 " idtCS=", cs,
                 " isOrig=", isOrig ? 1 : 0);
      }
#endif
      // Capture if caller is the client code, not the thunk/wrapper itself.
      // DOS/4GW's initial client CS commonly starts at 0x0F, so only the
      // known wrapper selectors are excluded here.
      if (oldCs != 0x8F && oldCs != 0x57 && oldCs != 0x08) {
        m_appPMVectors[targetVec].selector = targetSel;
        m_appPMVectors[targetVec].offset = targetOff;
        m_appPMVectors[targetVec].valid = true;
#if 0 && FADOR_ENABLE_DEBUG_DIAGNOSTICS
        LOG_INFO("APP-PM-VEC-SAVED: vec=0x", std::hex,
                 static_cast<uint32_t>(targetVec),
                 " -> ", targetSel, ":", targetOff,
                 " callerCS=", oldCs);
#endif
      }
    }

    // DPMI host stack switch simulation:
    // On real hardware, the DPMI host intercepts interrupts at ring 0
    // and reflects to the client's thunk handler with a host-managed
    // stack (ESP < 0x10000). Without this, DOS/4GW's 16-bit thunk code
    // truncates ESP > 0xFFFF during its SP save/restore, corrupting the
    // return path. We switch to a "reflection stack" at a low physical
    // address before pushing the IRET frame.
    //
    // For ALL hooked vectors (isOrig=false), save the interrupted
    // CS:EIP so the IRET handler can match this frame even when the
    // thunk rearranges its stack (physical-address matching fails).
    if (!isOrig) {
      auto &frame = m_cpu.lastHLEFrameMut();
      frame.origCS = oldCs;
      frame.origEIP = m_cpu.getEIP();
      frame.savedEAX = m_cpu.getReg32(EAX); // Save for bailout diagnostics
      uint32_t dos4gwHostSP = 0;
      if (!(m_cpu.getEFLAGS() & 0x00020000) && oldEsp > 0xFFFF &&
          dos4gwReflectionStack(dos4gwHostSP)) {
        frame.dpmiStackSwitch = true;
        frame.origESP = oldEsp;
        frame.origSS = oldSs;
        frame.origEFLAGS = m_cpu.getEFLAGS();
        frame.origDS = m_cpu.getSegReg(DS);
        frame.origES = m_cpu.getSegReg(ES);
        // DOS/4GW thunk expects to run on its own host stack (SS=0xAF)
        // with the app's SS:ESP pushed as part of a privilege-change
        // IRET frame. On real hardware the DPMI host does this at
        // ring 0; we emulate it here for software INTs too.
        if (oldSs == 0xAF) {
          // Already on host stack — keep current ESP.
        } else {
          // Verify 0xAF selector before using it as a data segment
          uint16_t selAF = 0xAF;
          uint32_t dsAFBase = 0;
          bool afValid = false;
          if (selAF & 0x04) { // LDT
            int idx = selAF >> 3;
            uint32_t ldtBase = m_cpu.getLDTR().base;
            uint32_t dLow = m_memory.lread32(ldtBase + idx * 8);
            uint32_t dHigh = m_memory.lread32(ldtBase + idx * 8 + 4);
            if (dHigh & 0x8000) { // Present
               dsAFBase = (dLow >> 16) | ((dHigh & 0xFF) << 16) | (dHigh & 0xFF000000);
               afValid = true;
            }
          }
          
          uint32_t hostSP = 0;
          if (afValid) {
            hostSP = m_memory.lread32(dsAFBase + 0x0A42);
          }

          if (afValid && hostSP != 0) {
            loadSegment(cpu::SS, 0xAF);
            m_cpu.setReg32(ESP, hostSP);
            privChange = true;
          } else {
            // If DOS/4GW's host stack selector is absent, stay on the
            // current PM stack rather than switching to a bogus 0xAF:4800
            // fallback frame.
            loadSegment(cpu::SS, oldSs);
          }
        }
        LOG_DEBUG("DPMI reflect: vec=0x", std::hex, (int)vector,
                  " origSS=0x", oldSs, " origESP=0x", oldEsp,
                  " newSS:ESP=", m_cpu.getSegReg(SS), ":",
                  m_cpu.getReg32(ESP));
      }
    }

    // Hardware-compatible entry order: push original EFLAGS first,
    // then update IF/TF for the handler context.
    clearIFOnEntry = isInterruptGate;

    if (privChange) {
      if (use32) {
        m_cpu.push32(oldSs);
        m_cpu.push32(oldEsp);
      } else {
        m_cpu.push16(oldSs);
        m_cpu.push16(static_cast<uint16_t>(oldEsp & 0xFFFF));
      }
    }

    if (use32) {
      m_cpu.push32(m_cpu.getEFLAGS());
      m_cpu.push32(oldCs);
      m_cpu.push32(m_cpu.getEIP());
    } else {
      m_cpu.push16(static_cast<uint16_t>(m_cpu.getEFLAGS() & 0xFFFF));
      m_cpu.push16(oldCs);
      m_cpu.push16(static_cast<uint16_t>(m_cpu.getEIP() & 0xFFFF));
    }

    // Record IRET frame location in HLE frame so the 0F FF handler
    // can find it even if client thunks modify ESP between push and handler.
    {
      auto &frame = m_cpu.lastHLEFrameMut();
      uint32_t ssB = m_cpu.getSegBase(cpu::SS);
      bool s32 = m_cpu.is32BitStack();
      uint32_t sp = s32 ? m_cpu.getReg32(ESP)
                        : static_cast<uint32_t>(m_cpu.getReg16(SP));
      frame.framePhysAddr = ssB + sp;
      frame.frameSP = sp;
      frame.stackIs32 = s32;
      frame.returnFrameBytes = use32 ? (privChange ? 20u : 12u)
                                     : (privChange ? 10u : 6u);
    }
  } else {
    // Real Mode IVT lookup
    ip = m_memory.lread16(vector * 4);
    cs = m_memory.lread16(vector * 4 + 2);
    eip32 = ip;
    use32 = false;

    // HLE shortcut: if the IVT still points to our original HLE stubs,
    // handle the interrupt directly without pushing an IRET frame.
    bool isOrig = m_bios.isOriginalIVT(vector, cs, eip32);
    if (isOrig) {
      if (m_dos.handleInterrupt(vector)) {
        if (m_dos.isParentRestored()) {
          m_dos.clearParentRestored();
          loadSegment(CS, m_cpu.getSegReg(CS));
          loadSegment(SS, m_cpu.getSegReg(SS));
          loadSegment(DS, m_cpu.getSegReg(DS));
          loadSegment(ES, m_cpu.getSegReg(ES));
          loadSegment(FS, m_cpu.getSegReg(FS));
          loadSegment(GS, m_cpu.getSegReg(GS));
        } else if (vector == 0x21 && m_dos.isExecTriggered()) {
          m_dos.clearExecTriggered();
          loadSegment(CS, m_cpu.getSegReg(CS));
          loadSegment(SS, m_cpu.getSegReg(SS));
          loadSegment(DS, m_cpu.getSegReg(DS));
          loadSegment(ES, m_cpu.getSegReg(ES));
          loadSegment(FS, m_cpu.getSegReg(FS));
          loadSegment(GS, m_cpu.getSegReg(GS));
        }
        return;
      }
      if (m_bios.handleInterrupt(vector)) {
        return;
      }
    }

    m_cpu.pushHLEFrame(use32, vector);

    m_cpu.push16(static_cast<uint16_t>(m_cpu.getEFLAGS() & 0xFFFF));
    m_cpu.push16(oldCs);
    m_cpu.push16(static_cast<uint16_t>(m_cpu.getEIP() & 0xFFFF));

    // Record IRET frame location for RM path
    {
      auto &frame = m_cpu.lastHLEFrameMut();
      uint32_t ssB = m_cpu.getSegBase(cpu::SS);
      uint32_t sp = static_cast<uint32_t>(m_cpu.getReg16(SP));
      frame.framePhysAddr = ssB + sp;
      frame.frameSP = sp;
      frame.stackIs32 = false;
      frame.returnFrameBytes = 6;
    }
  }

  uint32_t entryFlags = m_cpu.getEFLAGS() & clearTFMask;
  if (clearIFOnEntry) {
    entryFlags &= ~fador::cpu::FLAG_INTERRUPT;
  }
  m_cpu.setEFLAGS(entryFlags);
  loadSegment(CS, cs);
  m_cpu.setEIP(eip32);
}

// DOS/4GW keeps the stack pointer of its interrupt-reflection stack at
// offset 0A42h of its data selector 00AFh.  The reflection-stack emulation
// in triggerInterrupt/injectHardwareInterrupt must only engage when that
// structure really exists: other DPMI clients (PMODE/W, DOS/32A, CauseWay,
// DJGPP, ...) may have an unrelated descriptor at 00AFh, and treating it as
// DOS/4GW's discards the flags their handlers return (e.g. CF from INT 21h).
bool InstructionDecoder::dos4gwReflectionStack(uint32_t &hostSP) const {
  constexpr uint16_t kSel = 0x00AF;
  constexpr uint32_t kSpOffset = 0x0A42;
  if (!(m_cpu.getCR(0) & 1))
    return false;
  const auto &ldtr = m_cpu.getLDTR();
  const uint32_t idx = kSel >> 3;
  if (ldtr.base == 0 || idx * 8 + 7 > ldtr.limit)
    return false;
  const uint32_t lo = m_memory.lread32(ldtr.base + idx * 8);
  const uint32_t hi = m_memory.lread32(ldtr.base + idx * 8 + 4);
  const bool present = (hi & 0x8000) != 0;
  const bool codeOrData = (hi & 0x1000) != 0;
  const bool isCode = (hi & 0x0800) != 0;
  if (!present || !codeOrData || isCode)
    return false;
  uint32_t limit = (lo & 0xFFFF) | (hi & 0x000F0000);
  if (hi & 0x00800000)
    limit = (limit << 12) | 0xFFF;
  if (limit < kSpOffset + 3)
    return false;
  const uint32_t base = (lo >> 16) | ((hi & 0xFF) << 16) | (hi & 0xFF000000);
  const uint32_t sp = m_memory.lread32(base + kSpOffset);
  if (sp == 0)
    return false;
  hostSP = sp;
  return true;
}

void InstructionDecoder::injectHardwareInterrupt(uint8_t vector) {
  syncSegmentCacheIfNeeded();
  if (m_cpu.nativeProtection()) {
    nativeInterrupt(vector, false, false, 0);
    return;
  }

  // HLE fast-path: if the BIOS can handle this vector entirely in HLE,
  // just call the handler and skip the full interrupt dispatch.
  // For hooked vectors (like INT 8 under DOS/4GW), we MUST dispatch
  // through the thunk so the application's handler runs and updates
  // its own internal variables (e.g. DOOM's ticcount).
  // Exception: if the CPU is ALREADY executing inside the thunk's code
  // segment (e.g. during a DOS INT 21h call dispatched through DOS/4GW),
  // nesting another interrupt through the same thunk entry corrupts its
  // internal state. In that case, fall back to HLE.
  {
    bool useHLE = false;
    if (m_cpu.getCR(0) & 1) {
      uint32_t idtBase = m_cpu.getIDTR().base;
      uint32_t entryAddr = idtBase + vector * 8;
      uint32_t low = m_memory.lread32(entryAddr);
      uint32_t high = m_memory.lread32(entryAddr + 4);
      uint16_t idtSel = (low >> 16) & 0xFFFF;
      uint32_t idtOff = (low & 0xFFFF) | (high & 0xFFFF0000);
      useHLE = ((idtSel == 0x08 && idtOff == (0xF0100u + vector * 16)) ||
                (idtSel == 0x30 && idtOff == (0x0100u + vector * 16)));

      // If the IDT vector points to a 16-bit (D=0) code segment — i.e. a
      // DOS extender thunk — use HLE for vectors that have HLE handlers
      // (e.g. INT 8 timer). For other hardware IRQs (e.g. INT 9 keyboard),
      // let them dispatch through the thunk so the application's ISR runs.
      // The thunk's 16-bit dispatch code works correctly in our CPU because
      // triggerInterrupt handles 16-bit gate frames properly.
      //
      // EXCEPTION: if we're already inside the thunk (16-bit code), use HLE
      // for ALL hardware IRQs that have HLE handlers.  Dispatching a nested
      // hardware IRQ through the same thunk corrupts its internal state
      // (transfer stack, saved registers).  HLE consumes the scancode from
      // port 60h and sends EOI without disrupting the thunk.
      // This only describes DOS/4GW's 16-bit IRQ thunks.  Extenders that
      // run as their own host (DOS/32A, CauseWay, PMODE/W raw mode) also
      // use 16-bit IDT targets, and their handlers must see every IRQ.
      uint32_t dos4gwHostSP = 0;
      if (!useHLE && dos4gwReflectionStack(dos4gwHostSP)) {
        uint32_t descTableBase;
        if (idtSel & 0x04) {
          descTableBase = m_cpu.getLDTR().base;
        } else {
          descTableBase = m_cpu.getGDTR().base;
        }
        uint32_t descAddr = descTableBase + (idtSel & 0xFFF8);
        auto idtDesc = decodeDescriptor(
            m_memory.lread32(descAddr), m_memory.lread32(descAddr + 4));
        if (!idtDesc.is32Bit) {
          // Only force HLE for vectors where BIOS has an HLE handler.
          // INT 8 (timer): has HLE + ticcount increment.
          // INT 9 (keyboard): HLE only when already inside the thunk
          //   (16-bit code), which avoids corrupting thunk state.
          //   Otherwise dispatch through the thunk so the app's ISR runs.
          //   (BIOS buffer overflow bug was fixed, thunk dispatch works now.)
          if (vector == 0x08) {
            useHLE = true;
          } else if (vector == 0x09 && !m_cpu.is32BitCode()) {
            useHLE = true;
          }
        }
      }
    } else {
      // In real mode, only hardware IRQs with explicit BIOS HLE behavior
      // should short-circuit here. Other IRQs must dispatch through the IVT
      // so guest-installed handlers (or the BIOS machine-code handler) run.
      uint16_t ivtOff = m_memory.lread16(vector * 4);
      uint16_t ivtSeg = m_memory.lread16(vector * 4 + 2);
      useHLE = (vector == 0x08) && m_bios.isOriginalIVT(vector, ivtSeg, ivtOff);
    }
    if (useHLE && m_bios.handleInterrupt(vector)) {
      if (!(m_cpu.getCR(0) & 1) && vector == 0x08) {
        triggerInterrupt(0x1C);
      }

      // After HLE, emulate the Watcom timer ISR for INT 8.
      // For INT 9, HLE handled keyboard when inside the thunk (16-bit);
      // in 32-bit app code, we dispatch directly to the IDT handler below.
      if (vector != 0x09) {
        // INT 8 timer HLE emulation (Watcom ticcount).
        // Legacy DOOM-under-DOS/4GW workaround: it pokes a fixed address,
        // so only apply it when DOS/4GW's reflection stack is present;
        // for every other program it would read/patch arbitrary memory.
        uint32_t dos4gwSP = 0;
        if ((m_cpu.getCR(0) & 1) && m_cpu.is32BitCode() && vector == 0x08 &&
            dos4gwReflectionStack(dos4gwSP)) {
          uint32_t appHandler = m_memory.lread32(0x26D3E0);
          if (appHandler != 0) {
            // Look for: 8B 15 XX XX XX XX = MOV EDX, [imm32]
            // Handler might start with PUSH EDX (0x52), so check offset 0 or 1.
            uint32_t scan = appHandler;
            if (m_memory.lread8(scan) == 0x52) scan++; // skip PUSH EDX
            if (m_memory.lread8(scan) == 0x8B && m_memory.lread8(scan + 1) == 0x15) {
              uint32_t counterAddr = m_memory.lread32(scan + 2);
              if (counterAddr < fador::memory::MemoryBus::MEMORY_SIZE - 3) {
                uint32_t val = m_memory.lread32(counterAddr);
                m_memory.lwrite32(counterAddr, val + 1);
              }
            }
          }
        }
        return;
      }
      return;
    }
    if (useHLE) {
      // The HLE path was selected (INT vector has an HLE-only handler like
      // INT 8 timer) but handleInterrupt returned false. Send EOI as safety.
      m_bios.sendEOI(vector);
      return;
    }
  }

  uint16_t cs;
  uint32_t eip32;
  bool use32 = false;
  bool directAppPMDispatch = false;
  uint16_t oldCs = m_cpu.getSegReg(CS);
  uint16_t oldSs = m_cpu.getSegReg(SS);
  uint32_t oldEsp = m_cpu.getReg32(ESP);
  uint8_t oldCpl = oldCs & 3;

  bool clearIFOnEntry = true;
  constexpr uint32_t clearTFMask = ~fador::cpu::FLAG_TRAP;

  if (m_cpu.getCR(0) & 1) {
    uint32_t idtBase = m_cpu.getIDTR().base;
    uint32_t entryAddr = idtBase + vector * 8;
    uint32_t low = m_memory.lread32(entryAddr);
    uint32_t high = m_memory.lread32(entryAddr + 4);
    cs = (low >> 16) & 0xFFFF;
    eip32 = (low & 0xFFFF) | (high & 0xFFFF0000);

    // Gate type: bits 8-11 of high dword
    uint8_t type = (high >> 8) & 0x0F;
    use32 = (type & 0x08) != 0;
    bool isInterruptGate = (type & 0x01) == 0;

    auto decodeSelector = [&](uint16_t selector) -> Descriptor {
      if ((selector & 0xFFF8) == 0) {
        return {0, 0, false, false, 0, 0, true};
      }
      uint32_t tableBase = (selector & 0x04) ? m_cpu.getLDTR().base
                                             : m_cpu.getGDTR().base;
      uint32_t descAddr = tableBase + (selector & 0xFFF8);
      return decodeDescriptor(m_memory.lread32(descAddr),
                              m_memory.lread32(descAddr + 4));
    };

    // DOS/4GW's "convenient" IRQ hook mode installs its own wrapper in the
    // IDT and keeps the application's real PM handler behind INT 31h/0205h.
    // We capture that app vector when the game calls INT 31h and can deliver
    // the IRQ straight to it here, avoiding the fragile 16-bit thunk path.
    //
    // Only use direct dispatch when executing 32-bit code (the app).
    // When in 16-bit code (inside the thunk), the app's handler would run
    // on the thunk's stack, corrupting state.  In that case we fall back
    // to HLE above for vectors that support it.
    if (vector != 0x08 && m_cpu.is32BitCode()) {
      const auto &appVec = m_appPMVectors[vector];
      if (appVec.valid && (cs != appVec.selector || eip32 != appVec.offset)) {
        Descriptor appDesc = decodeSelector(appVec.selector);
        if (appDesc.isPresent && !appDesc.isSystem && appDesc.is32Bit &&
            (appDesc.type & 0x08)) {
          directAppPMDispatch = true;
          cs = appVec.selector;
          eip32 = appVec.offset;
          use32 = true;
          LOG_INFO("HW IRQ 0x", std::hex, (int)vector,
                   " direct→PM: sel=0x", cs, " off=0x", eip32);
        }
      }
    }

    uint8_t newCpl = cs & 3;

    LOG_DEBUG("HW IRQ PM 0x", std::hex, (int)vector, " selector: 0x", cs,
              " offset: 0x", eip32, " size: ", use32 ? 32 : 16, " type: 0x",
              (int)type, " CPL:", (int)oldCpl, "->", (int)newCpl);
    clearIFOnEntry = isInterruptGate;

    bool privChange = (newCpl < oldCpl) || (m_cpu.getEFLAGS() & 0x00020000);
    m_cpu.pushHLEFrame(use32, vector);

    // DPMI host stack switch simulation:
    // On real hardware, the DPMI host intercepts hardware interrupts at
    // ring 0, switches to its internal stack (SS=host_SS), and reflects
    // the interrupt to the client's PM handler (thunk). The thunk expects
    // SS to be the DOS extender's data segment (sel 0xAF for DOS/4GW)
    // with a stack pointer managed in its internal data at DS:0x0A42.
    // Without this, the thunk's 16-bit code operating on the app's
    // 32-bit stack (SS=0x177, ESP > 0xFFFF) corrupts state.
    // We switch SS to 0xAF and ESP to the DOS/4GW internal stack pointer.
    //
    // IMPORTANT: If the CPU is already on SS=0xAF (i.e. the interrupt
    // fired inside the thunk itself), do NOT switch to hostSP — the
    // thunk is already using SS:AF and hostSP may alias stack space
    // currently in use, causing the RM handler to overwrite the thunk's
    // local data. In that case, push the interrupt frame below the
    // current ESP like a normal same-privilege interrupt.
    bool isOrig = ((cs == 0x08 && eip32 == (0xF0100u + vector * 16)) ||
                   (cs == 0x30 && eip32 == (0x0100u + vector * 16)));
    uint32_t dos4gwHostSP = 0;
    if (!directAppPMDispatch && !isOrig && !(m_cpu.getEFLAGS() & 0x00020000) &&
        dos4gwReflectionStack(dos4gwHostSP)) {
      auto &frame = m_cpu.lastHLEFrameMut();
      frame.dpmiStackSwitch = true;
      frame.origESP = oldEsp;
      frame.origSS = oldSs;
      frame.origEIP = m_cpu.getEIP();
      frame.origCS = oldCs;
      frame.origEFLAGS = m_cpu.getEFLAGS();
      frame.origDS = m_cpu.getSegReg(DS);
      frame.origES = m_cpu.getSegReg(ES);
      // Save app's GPRs here (before thunk runs) so the PM handler
      // return interception restores the app's values, not the thunk's.
      frame.savedEAX = m_cpu.getReg32(EAX);
      frame.savedEBX = m_cpu.getReg32(EBX);
      frame.savedECX = m_cpu.getReg32(ECX);
      frame.savedEDX = m_cpu.getReg32(EDX);
      frame.savedESI = m_cpu.getReg32(ESI);
      frame.savedEDI = m_cpu.getReg32(EDI);
      frame.savedEBP = m_cpu.getReg32(EBP);
      frame.savedFS = m_cpu.getSegReg(FS);
      frame.savedGS = m_cpu.getSegReg(GS);
      frame.gprsPreSaved = true;

      if (oldSs == 0xAF) {
        // Already on the host stack — don't switch.  Keep the current ESP
        // so the interrupt frame is pushed below the thunk's live data.
        // Don't set privChange: same-privilege interrupts don't push SS:ESP.
        loadSegment(cpu::SS, oldSs);
        loadSegment(cpu::SS, oldSs);
      } else {
        // Transition from PM app stack → host stack.
        // The DOS/4GW thunk keeps its reflection stack pointer in selector
        // 0xAF, not necessarily in the current DS.
        uint16_t selAF = 0xAF;
        uint32_t dsAFBase = 0;
        bool afValid = false;
        if (selAF & 0x04) {
          int idx = selAF >> 3;
          uint32_t ldtBase = m_cpu.getLDTR().base;
          uint32_t dLow = m_memory.lread32(ldtBase + idx * 8);
          uint32_t dHigh = m_memory.lread32(ldtBase + idx * 8 + 4);
          if (dHigh & 0x8000) {
            dsAFBase = (dLow >> 16) | ((dHigh & 0xFF) << 16) |
                       (dHigh & 0xFF000000);
            afValid = true;
          }
        }

        uint32_t hostSP = 0;
        if (afValid) {
          hostSP = m_memory.lread32(dsAFBase + 0x0A42);
        }
        if (afValid && hostSP != 0) {
          loadSegment(cpu::SS, 0xAF);
          m_cpu.setReg32(ESP, hostSP);
          // Do NOT set privChange=true here.  On real hardware the DPMI
          // host at ring-0 receives the HW interrupt with SS:ESP pushed
          // by the CPU (privilege change), but then REFLECTS it to the
          // ring-3 thunk as a same-privilege frame WITHOUT SS:ESP.  The
          // host saves SS:ESP internally and restores them on IRET-to-
          // ring-3.  Pushing SS:ESP onto the thunk's stack causes a
          // 4-byte-per-IRQ drift that eventually corrupts the return
          // address and promotes a 16-bit IRET to 32-bit via the
          // conservative override scoring.
          privChange = false;
        } else {
          loadSegment(cpu::SS, oldSs);
        }
      }
    }

    if (privChange) {
      if (use32) {
        m_cpu.push32(oldSs);
        m_cpu.push32(oldEsp);
      } else {
        m_cpu.push16(oldSs);
        m_cpu.push16(static_cast<uint16_t>(oldEsp & 0xFFFF));
      }
    }

    if (use32) {
      m_cpu.push32(m_cpu.getEFLAGS());
      m_cpu.push32(oldCs);
      m_cpu.push32(m_cpu.getEIP());
    } else {
      m_cpu.push16(static_cast<uint16_t>(m_cpu.getEFLAGS() & 0xFFFF));
      m_cpu.push16(oldCs);
      m_cpu.push16(static_cast<uint16_t>(m_cpu.getEIP() & 0xFFFF));
    }

    // Record IRET frame location for HW IRQ path too
    {
      auto &frame = m_cpu.lastHLEFrameMut();
      uint32_t ssB = m_cpu.getSegBase(cpu::SS);
      bool s32 = m_cpu.is32BitStack();
      uint32_t sp = s32 ? m_cpu.getReg32(ESP)
                        : static_cast<uint32_t>(m_cpu.getReg16(SP));
      frame.framePhysAddr = ssB + sp;
      frame.frameSP = sp;
      frame.stackIs32 = s32;
      frame.returnFrameBytes = use32 ? (privChange ? 20u : 12u)
                                     : (privChange ? 10u : 6u);
    }
  } else {
    eip32 = m_memory.lread16(vector * 4);
    cs = m_memory.lread16(vector * 4 + 2);
    use32 = false;
    m_cpu.pushHLEFrame(use32, vector);
    m_cpu.push16(static_cast<uint16_t>(m_cpu.getEFLAGS() & 0xFFFF));
    m_cpu.push16(oldCs);
    m_cpu.push16(static_cast<uint16_t>(m_cpu.getEIP() & 0xFFFF));

    // Record IRET frame location for HW IRQ RM path
    {
      auto &frame = m_cpu.lastHLEFrameMut();
      uint32_t ssB = m_cpu.getSegBase(cpu::SS);
      uint32_t sp = static_cast<uint32_t>(m_cpu.getReg16(SP));
      frame.framePhysAddr = ssB + sp;
      frame.frameSP = sp;
      frame.stackIs32 = false;
      frame.returnFrameBytes = 6;
    }
  }

  uint32_t entryFlags = m_cpu.getEFLAGS() & clearTFMask;
  if (clearIFOnEntry) {
    entryFlags &= ~fador::cpu::FLAG_INTERRUPT;
  }
  m_cpu.setEFLAGS(entryFlags);
  loadSegment(CS, cs);
  m_cpu.setEIP(eip32);
}

void InstructionDecoder::syncSegments() {
  uint8_t dirtyMask = m_cpu.getDirtySegmentMask();
  for (int i = 0; i < 6; ++i) {
    SegRegIndex seg = static_cast<SegRegIndex>(i);
    if (dirtyMask & (1u << i)) {
      m_cpu.loadSegment(seg, m_cpu.getSegReg(static_cast<uint8_t>(i)));
    }
    m_segBase[i] = m_cpu.getSegBase(static_cast<uint8_t>(i));
  }
  m_cachedSegStateVersion = m_cpu.getSegmentStateVersion();
  if (m_cycleTableModel != &m_cpu.model()) [[unlikely]] {
    m_cycleTableModel = &m_cpu.model();
    std::memcpy(m_cycleTable.data(), m_cpu.cycleTable(), m_cycleTable.size());
    // Predecoded entries carry cycle costs and model-gated decisions.
    flushDecodedCache();
  }
}

InstructionDecoder::Descriptor
InstructionDecoder::decodeDescriptor(uint32_t low, uint32_t high) {
  Descriptor desc;
  // Base address: low bits 16-31, high bits 0-7 and 24-31
  desc.base = ((low >> 16) & 0xFFFF) | ((high & 0x000000FF) << 16) |
              (high & 0xFF000000);

  // Segment Limit: low bits 0-15, high bits 16-19
  uint32_t limit = (low & 0xFFFF) | (high & 0x000F0000);
  if (high & 0x00800000) { // Granularity (G) bit (bit 23 of high dword)
    desc.limit = (limit << 12) | 0xFFF;
  } else {
    desc.limit = limit;
  }

  desc.is32Bit = (high & 0x00400000) != 0;   // D/B bit (bit 22 of high dword)
  desc.isPresent = (high & 0x00008000) != 0; // P bit (bit 15 of high dword)
  desc.dpl = (high >> 13) & 3; // DPL bits (bits 13-14 of high dword)
  desc.isSystem = (high & 0x00001000) ==
                  0; // S bit (bit 12 of high dword): 0=Sys, 1=Code/Data
  desc.type = (high >> 8) & 0x0F; // Type bits (bits 8-11 of high dword)

  return desc;
}

void InstructionDecoder::loadSegment(SegRegIndex seg, uint16_t selector) {
  m_cpu.loadSegment(seg, selector);
  syncSegments();
}

} // namespace fador::cpu
