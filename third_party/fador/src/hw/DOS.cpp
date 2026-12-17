#include <cstring>
#include "../memory/himem/HIMEM.hpp"

#include "../utils/Logger.hpp"
#include "DOS.hpp"
#include "VideoText.hpp"
#include "CMOSRTC.hpp"
#include "MachineTime.hpp"
#include "DPMI.hpp"
#include "KeyboardController.hpp"
#include "ProgramLoader.hpp"
#include "VGAController.hpp"
#include <algorithm>
#include <chrono>
#include <cctype>
#include <ctime>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <thread>

namespace fs = std::filesystem;

namespace fador::hw {

namespace {

std::string upperASCII(std::string value) {
  std::transform(value.begin(), value.end(), value.begin(),
                 [](unsigned char ch) {
                   return static_cast<char>(std::toupper(ch));
                 });
  return value;
}

bool isEMSDeviceProbe(const std::string &filename) {
  const std::string leaf = upperASCII(fs::path(filename).filename().string());
  return leaf == "EMMXXXX0" || leaf == "EMMQXXX0";
}

constexpr uint16_t kEMSPrivateApiOffset = 0x0070;
constexpr uint16_t kEMSPrivateApiSegment = 0xF000;
constexpr uint16_t kEMSDeviceHeaderOffset = 0x0000;
constexpr uint32_t kEMSImportRecordPhys = 0xF1100;
constexpr uint8_t kEMSImportMajorVersion = 0x01;
constexpr uint8_t kEMSImportMinorVersion = 0x10;

constexpr uint16_t kListOfListsSeg = 0x0050;
constexpr uint16_t kListOfListsOff = 0x0020;
constexpr uint16_t kDos5NulHeaderOff = kListOfListsOff + 0x22;
constexpr uint16_t kClockDeviceHeaderOff = 0x0100;
constexpr uint16_t kConDeviceHeaderOff = 0x0120;
constexpr uint16_t kDeviceRetfStubOff = 0x0180;

constexpr uint16_t kNulDeviceAttr = 0x8004;
constexpr uint16_t kClockDeviceAttr = 0x8008;
constexpr uint16_t kConDeviceAttr = 0x8013;

uint32_t farPtr(uint16_t seg, uint16_t off) {
  return (static_cast<uint32_t>(seg) << 16) | off;
}

void writeBlankPaddedDeviceName(memory::MemoryBus &memory, uint32_t physAddr,
                                const std::string &name) {
  for (size_t index = 0; index < 8; ++index) {
    const uint8_t value = index < name.size()
                              ? static_cast<uint8_t>(name[index])
                              : static_cast<uint8_t>(' ');
    memory.write8(physAddr + 0x0A + static_cast<uint32_t>(index), value);
  }
}

void writeCharacterDeviceHeader(memory::MemoryBus &memory, uint16_t seg,
                                uint16_t off, uint32_t nextDriver,
                                uint16_t attributes, uint16_t entryOff,
                                const std::string &name) {
  const uint32_t phys = (static_cast<uint32_t>(seg) << 4) + off;
  memory.write32(phys + 0x00, nextDriver);
  memory.write16(phys + 0x04, attributes);
  memory.write16(phys + 0x06, entryOff);
  memory.write16(phys + 0x08, entryOff);
  writeBlankPaddedDeviceName(memory, phys, name);
}

void initializeDOSListOfLists(memory::MemoryBus &memory, uint16_t firstMCBSegment) {
  const uint32_t listPhys =
      (static_cast<uint32_t>(kListOfListsSeg) << 4) + kListOfListsOff;

  if (uint8_t *listData = memory.directAccess(listPhys)) {
    std::fill_n(listData, 0x80, 0);
  }

  memory.write16(listPhys - 2, firstMCBSegment);
  memory.write32(listPhys + 0x08, farPtr(kListOfListsSeg, kClockDeviceHeaderOff));
  memory.write32(listPhys + 0x0C, farPtr(kListOfListsSeg, kConDeviceHeaderOff));
  memory.write8(listPhys + 0x21, 3); // local drives A:-C:

  memory.write8((static_cast<uint32_t>(kListOfListsSeg) << 4) + kDeviceRetfStubOff,
                0xCB);

  writeCharacterDeviceHeader(memory, kListOfListsSeg, kDos5NulHeaderOff,
                             farPtr(kListOfListsSeg, kClockDeviceHeaderOff),
                             kNulDeviceAttr, kDeviceRetfStubOff, "NUL");
  writeCharacterDeviceHeader(memory, kListOfListsSeg, kClockDeviceHeaderOff,
                             farPtr(kListOfListsSeg, kConDeviceHeaderOff),
                             kClockDeviceAttr, kDeviceRetfStubOff, "CLOCK$");
  writeCharacterDeviceHeader(memory, kListOfListsSeg, kConDeviceHeaderOff,
                             farPtr(kEMSPrivateApiSegment, kEMSDeviceHeaderOffset),
                             kConDeviceAttr, kDeviceRetfStubOff, "CON");
}

} // namespace

DOS::DOS(cpu::CPU &cpu, memory::MemoryBus &memory)
    : m_cpu(cpu), m_memory(memory) {
  m_himem = std::make_unique<memory::HIMEM>();
  const CivilDateTime host = hostLocalTime(); // main may set a fixed date
  setDate(host.year, host.month, host.day);
}

void DOS::setDate(int year, int month, int day) {
  m_dateDays = daysFromCivil(year, month, day);
}

DOS::ClockReading DOS::readClock() {
  // Midnight passed since the last read (the flag is a count on some
  // BIOSes; like MS-DOS, advance one day per set flag).
  if (m_memory.read8(0x470) != 0) {
    m_memory.write8(0x470, 0);
    ++m_dateDays;
  }
  const uint64_t ticks = m_memory.read32(0x46C) % kBiosTicksPerDay;
  const uint64_t cs = ticks * 8'640'000 / kBiosTicksPerDay; // 1/100 s of day
  ClockReading r;
  civilFromDays(m_dateDays, r.dateTime.year, r.dateTime.month,
                r.dateTime.day);
  r.dateTime.hour = static_cast<int>(cs / 360'000);
  r.dateTime.minute = static_cast<int>(cs / 6'000 % 60);
  r.dateTime.second = static_cast<int>(cs / 100 % 60);
  r.hundredths = static_cast<int>(cs % 100);
  r.weekday = weekdayFromDays(m_dateDays);
  return r;
}

void DOS::stampNow(uint16_t &fileDate, uint16_t &fileTime) {
  const CivilDateTime now = readClock().dateTime;
  fileTime = static_cast<uint16_t>(((now.hour & 0x1F) << 11) |
                                   ((now.minute & 0x3F) << 5) |
                                   ((now.second / 2) & 0x1F));
  fileDate = static_cast<uint16_t>((((now.year - 1980) & 0x7F) << 9) |
                                   (now.month << 5) | (now.day & 0x1F));
}

void DOS::setDriveManager(DriveManager *dm) {
  m_driveManager = dm;
  if (dm) {
    m_mscdex = std::make_unique<cdrom::Mscdex>(m_cpu, m_memory, *dm);
    m_mscdex->initializeDeviceHeader();
  } else {
    m_mscdex.reset();
  }
}

void DOS::resetStdHandles() {
  for (uint8_t i = 0; i < 5; ++i) {
    auto fh = std::make_shared<FileHandle>();
    fh->kind = FileHandle::Kind::Console;
    fh->device = i;
    m_stdHandles[i] = std::move(fh);
  }
}

std::shared_ptr<DOS::FileHandle> *DOS::handleSlot(uint16_t handle) {
  if (handle < 5)
    return m_stdHandles[handle] ? &m_stdHandles[handle] : nullptr;
  if (static_cast<size_t>(handle - 5) < m_fileHandles.size() &&
      m_fileHandles[handle - 5])
    return &m_fileHandles[handle - 5];
  return nullptr;
}

// Closes what a handle refers to when it is the last reference.
void DOS::releaseHandle(std::shared_ptr<FileHandle> &slot) {
  if (slot && slot.use_count() == 1 && slot->kind == FileHandle::Kind::File)
    slot->stream.close();
  slot.reset();
}

bool DOS::readConsole(uint32_t bufAddr, uint16_t count) {
  if (m_stdinFromData) { // "< file": raw bytes, then end of file
    size_t n = std::min<size_t>(count, m_stdinData.size() - m_stdinPos);
    for (size_t i = 0; i < n; ++i)
      m_memory.write8(bufAddr + static_cast<uint32_t>(i),
                      static_cast<uint8_t>(m_stdinData[m_stdinPos + i]));
    m_stdinPos += n;
    m_cpu.setReg16(cpu::AX, static_cast<uint16_t>(n));
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    return true;
  }
  // Cooked CON input: a whole line is edited (echo, backspace) and then
  // returned with CR LF, over as many reads as the caller needs.
  while (m_conPending.empty()) {
    if (m_kbd && !m_kbd->hasKey() && m_pollInput)
      m_pollInput();
    if (!m_kbd || !m_kbd->hasKey())
      return false;
    auto [ascii, scancode] = m_kbd->popKey();
    if (ascii == 0)
      continue; // extended keys are not part of a line
    if (ascii == 0x0D) {
      writeCharToVRAM(0x0D);
      writeCharToVRAM(0x0A);
      m_conPending = m_conLine + "\r\n";
      m_conLine.clear();
    } else if (ascii == 0x08) {
      if (!m_conLine.empty()) {
        m_conLine.pop_back();
        writeCharToVRAM(0x08);
        writeCharToVRAM(' ');
        writeCharToVRAM(0x08);
      }
    } else if (ascii == 0x1B) { // Esc: cancel the line
      m_conLine.clear();
      writeCharToVRAM('\\');
      writeCharToVRAM(0x0D);
      writeCharToVRAM(0x0A);
    } else if (m_conLine.size() < 127) {
      m_conLine += static_cast<char>(ascii);
      if (ascii == 0x1A) { // ^Z shows as ^Z
        writeCharToVRAM('^');
        writeCharToVRAM('Z');
      } else {
        writeCharToVRAM(ascii);
      }
    }
  }
  size_t n = std::min<size_t>(count, m_conPending.size());
  for (size_t i = 0; i < n; ++i)
    m_memory.write8(bufAddr + static_cast<uint32_t>(i),
                    static_cast<uint8_t>(m_conPending[i]));
  m_conPending.erase(0, n);
  m_cpu.setReg16(cpu::AX, static_cast<uint16_t>(n));
  m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
  return true;
}

void DOS::initialize() {
  LOG_INFO("DOS: Kernel initialized (v2.2).");
  resetStdHandles();

  // Setup initial MCB chain
  // Block 1: System sentinel at FIRST_MCB_SEGMENT (0x800)
  MCB system;
  system.type = 'M';
  system.owner = 0x0008; // System
  system.size = 0x10;    // 256 bytes
  strcpy(system.name, "SDATA");
  writeMCB(FIRST_MCB_SEGMENT, system);

  // Block 2: a small free block below the first program.  On a real
  // MS-DOS machine one is left behind when COMMAND.COM's environment block
  // grows (DOSBox reproduces it the same way).  Programs depend on it:
  // small AH=48h allocations land there instead of right after their own
  // block, where they would stop the PSP block from growing with AH=4Ah
  // (Cannon Fodder 2's sbrk heap, for example).
  MCB hole;
  hole.type = 'M';
  hole.owner = 0;
  hole.size = LOW_FREE_HOLE_PARAS;
  for (int i = 0; i < 8; ++i) hole.name[i] = 0;
  const uint16_t holeSeg = FIRST_MCB_SEGMENT + 0x10 + 1;
  writeMCB(holeSeg, hole);

  // Block 3: User program block, initially owned by the program PSP
  uint16_t freeSeg = holeSeg + LOW_FREE_HOLE_PARAS + 1;
  MCB free;
  free.type = 'Z';
  free.owner = freeSeg + 1; // Owned by the program PSP (0x0817)
  free.size = LAST_PARA - freeSeg;
  for (int i = 0; i < 8; ++i) free.name[i] = 0;
  writeMCB(freeSeg, free);

  initializeDOSListOfLists(m_memory, FIRST_MCB_SEGMENT);
  if (m_mscdex) {
    m_mscdex->initializeDeviceHeader();
  }

  // Initialize Fake Shell PSP at segment 0x0070
  // Write parent PSP segment to 0x0070 (itself) at offset 0x16 (physical 0x0716)
  m_memory.write16((0x0070 << 4) + 0x16, 0x0070);

  LOG_INFO("DOS: Initial MCB chain setup. System block at 0x", std::hex,
           FIRST_MCB_SEGMENT, " size 0x10; Free block at 0x", freeSeg, 
           " size 0x", free.size);

  // Default DTA is at offset 0x80 of the loaded program PSP
  m_pspSegment = freeSeg + 1; 
  m_currentPSPValue = m_pspSegment;
  m_dtaPtr = 0x00000080;

  // Initialize standard handles in default PSP's JFT
  uint32_t defaultPspAddr = (static_cast<uint32_t>(m_pspSegment) << 4);
  for (int i = 0; i < 5; ++i) {
    m_memory.write8(defaultPspAddr + 0x18 + i, static_cast<uint8_t>(i));
  }
  for (int i = 5; i < 20; ++i) {
    m_memory.write8(defaultPspAddr + 0x18 + i, 0xFF);
  }
}

void DOS::setExtendedError(uint16_t code, uint8_t errorClass, uint8_t action, uint8_t locus) {
  m_lastErrorCode = code;
  m_lastErrorClass = errorClass;
  m_lastErrorAction = action;
  m_lastErrorLocus = locus;
}

void DOS::syncJFT(uint16_t handle, uint8_t sftIndex) {
  if (m_pspSegment != 0 && handle < 20) {
    m_memory.write8((static_cast<uint32_t>(m_pspSegment) << 4) + 0x18 + handle, sftIndex);
  }
}

bool DOS::handleInterrupt(uint8_t vector) {
  switch (vector) {
  case 0x20: // Terminate
    terminateProcess(0);
    return true;
  case 0x21: // DOS API
    m_cpu.addGuestCycles(hle_cost::kDos);
    handleDOSService();
    return true;
  case 0x25: { // Absolute Disk Read
    uint8_t drive = m_cpu.getReg8(cpu::AL);
    uint16_t cx = m_cpu.getReg16(cpu::CX);
    // Push caller flags on stack (INT 25h/26h leaves flags on stack)
    m_cpu.push16(static_cast<uint16_t>(m_cpu.getEFLAGS() & 0xFFFF));
    if (drive > 25) {
      m_cpu.setReg16(cpu::AX, 0x0201); // Unknown unit / drive not ready
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      return true;
    }
    uint32_t bufAddr = 0;
    uint32_t numSectors = 0;
    if (cx == 0xFFFF) { // Extended disk packet (>32MB)
      uint16_t ds = m_cpu.getSegReg(cpu::DS);
      uint16_t bx = m_cpu.getReg16(cpu::BX);
      uint32_t pktAddr = (static_cast<uint32_t>(ds) << 4) + bx;
      numSectors = m_memory.read16(pktAddr + 4);
      uint16_t bufOff = m_memory.read16(pktAddr + 6);
      uint16_t bufSeg = m_memory.read16(pktAddr + 8);
      bufAddr = (static_cast<uint32_t>(bufSeg) << 4) + bufOff;
    } else {
      numSectors = cx;
      bufAddr = m_cpu.getSegBase(cpu::DS) + m_cpu.getReg16(cpu::BX);
    }
    uint32_t totalBytes = numSectors * 512;
    for (uint32_t i = 0; i < totalBytes; ++i) {
      m_memory.write8(bufAddr + i, 0);
    }
    m_cpu.setReg16(cpu::AX, 0x0000);
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    LOG_DOS("DOS: INT 25h Absolute Disk Read drive=", (int)drive, " sectors=", numSectors);
    return true;
  }
  case 0x26: { // Absolute Disk Write
    uint8_t drive = m_cpu.getReg8(cpu::AL);
    m_cpu.push16(static_cast<uint16_t>(m_cpu.getEFLAGS() & 0xFFFF));
    if (drive > 25) {
      m_cpu.setReg16(cpu::AX, 0x0201);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      return true;
    }
    m_cpu.setReg16(cpu::AX, 0x0000);
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    LOG_DOS("DOS: INT 26h Absolute Disk Write drive=", (int)drive);
    return true;
  }
  case 0x27: { // Terminate and Stay Resident (TSR, DOS 1.x style)
    uint16_t dx = m_cpu.getReg16(cpu::DX);
    uint16_t residentParas = (dx + 15) >> 4;
    LOG_DOS("DOS: INT 27h TSR paragraphs=", residentParas);
    terminateProcess(0, 3, residentParas);
    return true;
  }
  case 0x28: { // DOS Idle
    if (m_idleCallback) {
      m_idleCallback();
    }
    return true;
  }
  case 0x29: { // Fast Console Output
    uint8_t al = m_cpu.getReg8(cpu::AL);
    writeCharToVRAM(al);
    return true;
  }
  case 0x2A: { // Network / Critical Section
    uint8_t ah = m_cpu.getReg8(cpu::AH);
    if (ah == 0x00) {
      m_cpu.setReg8(cpu::AL, 0x00); // Network not installed
    }
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    return true;
  }
  case 0x2E: { // Alternate Shell Exec Command
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    return true;
  }
  case 0x3F: { // Overlay Manager / Generic Proxy (VROOMM / FBOV)
    uint16_t cs = m_cpu.getSegReg(cpu::CS);

    uint32_t addr = m_cpu.getSegBase(cpu::CS) + m_cpu.getEIP();

    // Metadata follows INT 3F: [uint16_t offset, uint16_t segmentIndex]
    uint16_t targetOffset = m_memory.read16(addr);
    uint16_t segIndex = m_memory.read16(addr + 2);
    LOG_DOS("DOS: VROOMM thunk raw: ", std::hex, m_memory.read8(addr), " ",
            m_memory.read8(addr + 1), " ", m_memory.read8(addr + 2), " ",
            m_memory.read8(addr + 3));
    LOG_DOS("DOS: VROOMM interpreted: segIndex=", std::dec, segIndex, " (0x",
            std::hex, segIndex, ") offset=0x", targetOffset);

    uint16_t loadedSeg = 0;
    if (segIndex == 0) {
      if (!m_neSegments.empty())
        loadedSeg = loadOverlaySegment(0);
    } else {
      const uint16_t internalSegIdx = static_cast<uint16_t>(segIndex - 1);
      if (internalSegIdx < m_neSegments.size()) {
        loadedSeg = loadOverlaySegment(internalSegIdx);
      } else {
        auto it = std::find_if(
            m_fbovOverlays.begin(), m_fbovOverlays.end(),
            [segIndex](const FBOVOverlay &overlay) {
              return overlay.overlayId == segIndex;
            });
        if (it != m_fbovOverlays.end()) {
          loadedSeg =
              loadFBOVOverlay(static_cast<size_t>(std::distance(
                  m_fbovOverlays.begin(), it)));
        }
      }
    }

    if (loadedSeg == 0) {
      LOG_ERROR("DOS: VROOMM/FBOV failed to resolve overlay id ", std::dec,
                segIndex, " (NE segments=", m_neSegments.size(),
                " FBOV blocks=", m_fbovOverlays.size(), ")");
      return true;
    }

    // Patch the thunk at [CS:InstructionStartEIP] with a JMP FAR (EA OO OO SS SS)
    uint32_t thunkStart = m_cpu.getSegBase(cpu::CS) + m_cpu.getInstructionStartEIP();
    m_memory.write8(thunkStart, 0xEA); // JMP far
    m_memory.write16(thunkStart + 1, targetOffset);
    m_memory.write16(thunkStart + 3, loadedSeg);

    LOG_DOS("DOS: Thunk at ", std::hex, cs, ":", m_cpu.getInstructionStartEIP(), " patched to JMP ",
            loadedSeg, ":", targetOffset);

    // Rewind EIP to re-execute the patched instruction
    m_cpu.setEIP(m_cpu.getInstructionStartEIP());
    return true;
  }
  case 0x2F: { // Multiplex
    uint16_t ax = m_cpu.getReg16(cpu::AX);
    // Let XMS calls (AX=4300h/4310h) fall through to BIOS handler
    if (ax == 0x4300 || ax == 0x4310)
      return false;
    if (ax == 0x1200) {
      // DOS 3.0+ internal - installation check
      m_cpu.setReg8(cpu::AL, 0xFF);
      return true;
    }
    if (ax == 0x1600) {
      // Windows 3.x/9x installation check: 00h = not running
      m_cpu.setReg8(cpu::AL, 0x00);
      return true;
    }
    if (ax == 0x4A01 || ax == 0x4A02) {
      // DOS 5+ HMA allocate / query
      m_cpu.setReg16(cpu::BX, 0x0000);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      return true;
    }
    if (ax == 0xFB42) {
      uint16_t bx = m_cpu.getReg16(cpu::BX);
      LOG_DEBUG("DOS: INT 2Fh AX=FB42h Borland DPMILOAD subfunction BX=0x", std::hex, bx);
      if (bx == 0x0014 || bx == 0x0015) {
        // Installation check (0x14) and alternative check (0x15 used by
        // Borland TC.EXE during its DPMILOAD callback). Return BX=0
        // when DPMI is active, otherwise leave BX unchanged (non-zero).
        if (m_dpmi && m_dpmi->isActive()) {
          m_cpu.setReg16(cpu::BX, 0x0000);
        }
        return true;
      } else if (bx == 0x000A) {
        // Init DPMI Host / Spawn Subshell. Return DX=0 (success) to
        // allow Borland DPMILOAD to continue initialization.
        m_cpu.setReg16(cpu::DX, 0x0000);
        return true;
      }
      return true;
    }
    if (ax == 0x1687) {
      if (m_dpmi) {
        m_dpmi->handleDetect();
        LOG_DEBUG("DOS: INT 2Fh AX=1687h (DPMI query) → DPMI available");
      } else {
        LOG_DEBUG("DOS: INT 2Fh AX=1687h (DPMI query) returning NOT SUPPORTED");
        m_cpu.setReg8(cpu::AL, 0x00);
      }
    } else if (ax == 0x1686) {
      uint16_t mode = (m_cpu.getCR(0) & 1) ? 0x0001 : 0x0000;
      LOG_DEBUG("DOS: INT 2Fh AX=1686h (Get CPU Mode) -> ",
                (mode == 1 ? "Protected Mode" : "Real Mode"));
      m_cpu.setReg16(cpu::AX, mode);
    } else if (ax == 0x1680) {
      // Release time slice (no-op)
      m_cpu.setReg8(cpu::AL, 0x00);

    } else if ((ax >> 8) == 0x15) {
      if (m_mscdex) {
        return m_mscdex->handleInt2F();
      }
      LOG_DEBUG("DOS: INT 2Fh CD-ROM/MSCDEX Multiplex, AX=0x", std::hex, ax, " -> Not installed");
      m_cpu.setReg8(cpu::AL, 0x00);
      if (ax == 0x1500) {
        m_cpu.setReg16(cpu::BX, 0x0000);
        m_cpu.setReg16(cpu::CX, 0x0000);
      } else if (ax == 0x150B) {
        m_cpu.setReg16(cpu::AX, 0x0000);
      }
    } else {
      LOG_DOS("DOS: INT 2Fh Multiplex (unhandled), AX=0x", std::hex, ax);
      // Default to AL=00h for unhandled DOS internal multiplex calls (AH=12h).
      // Other unknown multiplex calls (e.g. Borland TC.EXE checking AX=FB43h)
      // should leave registers unchanged so callers can detect installation absence.
      if ((ax >> 8) == 0x12) {
        m_cpu.setReg8(cpu::AL, 0x00);
        return true;
      }
      return false;
    }
    return true;
  }
  case 0x31: { // DPMI
    uint16_t ax = m_cpu.getReg16(cpu::AX);
    LOG_DEBUG("[DPMI] INT 31h AX=0x", std::hex, ax);
    if (m_dpmi)
      return m_dpmi->handleInt31();
    return false;
  }
  case 0xE1: { // DPMI entry point (triggered by 0F FF E1 at F000:0050)
    if (m_dpmi)
      return m_dpmi->handleEntry();
    return false;
  }
  case 0xE2: { // DPMI raw mode switch PM→RM
    if (m_dpmi) {
      m_dpmi->handleRawSwitchPMtoRM();
      return true;
    }
    return false;
  }
  case 0xE3: { // DPMI raw mode switch RM→PM
    if (m_dpmi) {
      m_dpmi->handleRawSwitchRMtoPM();
      return true;
    }
    return false;
  }
  }
  return false;
}

void DOS::handleDOSService() {
  uint8_t ah = m_cpu.getReg8(cpu::AH);
  LOG_DEBUG("[DOS] INT 21h AH=0x", std::hex, (int)ah, " AL=0x",
            (int)m_cpu.getReg8(cpu::AL), " BX=0x", m_cpu.getReg16(cpu::BX),
            " CX=0x", m_cpu.getReg16(cpu::CX), " DX=0x",
            m_cpu.getReg16(cpu::DX), " DS=0x", m_cpu.getSegReg(cpu::DS),
            " from ", m_cpu.getSegReg(cpu::CS), ":",
            m_cpu.getInstructionStartEIP(), (m_cpu.getCR(0) & 1) ? " PM" : " RM");
  switch (ah) {
  case 0x00: // Terminate Program (same as INT 20h)
    terminateProcess(0);
    return;
  case 0x01: { // Read Character with Echo (blocking)
    if (m_hasPendingExtKey) {
      m_hasPendingExtKey = false;
      m_cpu.setReg8(cpu::AL, m_pendingExtScancode);
      break;
    }
    if (!m_kbd || !m_kbd->hasKey()) {
      if (m_pollInput) {
        m_pollInput();
      }
      if (!m_kbd || !m_kbd->hasKey()) {
        // Rewind EIP before m_idleCallback() so an injected IRQ saves/enters cleanly.
        m_cpu.setEIP(m_cpu.getInstructionStartEIP());
        if (m_idleCallback)
          m_idleCallback(); // waits for the next event (host or virtual)
        else
          std::this_thread::sleep_for(std::chrono::milliseconds(1));
        return;
      }
    }
    {
      auto [ascii, scancode] = m_kbd->popKey();
      if (ascii == 0 && scancode != 0) {
        m_hasPendingExtKey = true;
        m_pendingExtScancode = scancode;
      }
      m_cpu.setReg8(cpu::AL, ascii);
      if (ascii >= 0x20)
        writeCharToVRAM(ascii);
    }
    break;
  }
  case 0x02: { // Print Character
    uint8_t c = m_cpu.getReg8(cpu::DL);
    writeCharToVRAM(c);
    break;
  }
  case 0x03: { // STDAUX - Read Character from Auxiliary Device
    m_cpu.setReg8(cpu::AL, 0x00);
    LOG_DOS("DOS: STDAUX read -> AL=0x00");
    break;
  }
  case 0x04: { // STDAUX - Write Character to Auxiliary Device
    uint8_t dl = m_cpu.getReg8(cpu::DL);
    LOG_DOS("DOS: STDAUX write char 0x", std::hex, (int)dl);
    break;
  }
  case 0x05: { // STDPRN - Write Character to Printer
    uint8_t dl = m_cpu.getReg8(cpu::DL);
    LOG_DOS("DOS: STDPRN write char 0x", std::hex, (int)dl);
    break;
  }
  case 0x06: { // Direct Console I/O
    uint8_t dl = m_cpu.getReg8(cpu::DL);
    if (dl != 0xFF) {
      writeCharToVRAM(dl);
    } else {
      if (m_hasPendingExtKey) {
        m_hasPendingExtKey = false;
        m_cpu.setReg8(cpu::AL, m_pendingExtScancode);
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_ZERO);
      } else {
        if (m_kbd && !m_kbd->hasKey() && m_pollInput) {
          m_pollInput();
        }
        bool hadKeyBeforeIdle = (m_kbd && m_kbd->hasKey());
        if (!hadKeyBeforeIdle) {
          // Set return state before m_idleCallback() in case it injects an IRQ.
          m_cpu.setReg8(cpu::AL, 0);
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_ZERO);
          if (m_idleCallback) {
            m_idleCallback();
          }
        } else if (m_idleCallback) {
          m_idleCallback();
        }
        if (m_kbd && m_kbd->hasKey()) {
          auto [ascii, scancode] = m_kbd->popKey();
          if (ascii == 0 && scancode != 0) {
            m_hasPendingExtKey = true;
            m_pendingExtScancode = scancode;
          }
          m_cpu.setReg8(cpu::AL, ascii);
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_ZERO);
        }
      }
    }
    break;
  }
  case 0x07:   // Direct Character Input (no echo, no Ctrl-C check)
  case 0x08: { // Character Input (no echo, Ctrl-C check)
    // If a pending extended key scancode exists from a previous call
    // (AL=0 returned, scancode deferred), return it now.
    if (m_hasPendingExtKey) {
      m_hasPendingExtKey = false;
      m_cpu.setReg8(cpu::AL, m_pendingExtScancode);
      break;
    }
    if (!m_kbd || !m_kbd->hasKey()) {
      if (m_pollInput) {
        m_pollInput();
      }
      if (!m_kbd || !m_kbd->hasKey()) {
        // Rewind EIP before m_idleCallback() so an injected IRQ saves/enters cleanly.
        m_cpu.setEIP(m_cpu.getInstructionStartEIP());
        if (m_idleCallback)
          m_idleCallback(); // waits for the next event (host or virtual)
        else
          std::this_thread::sleep_for(std::chrono::milliseconds(1));
        return;
      }
    }
    {
      auto [ascii, scancode] = m_kbd->popKey();
      // DOS extended key protocol: when ASCII=0 and scancode!=0,
      // return AL=0 now and defer the scancode for the next call.
      if (ascii == 0 && scancode != 0) {
        m_hasPendingExtKey = true;
        m_pendingExtScancode = scancode;
      }
      m_cpu.setReg8(cpu::AL, ascii);
    }
    break;
  }
  case 0x09: {                              // Print String
    uint32_t dx = m_cpu.getReg32(cpu::EDX); // Supports 32-bit offset
    uint32_t addr = m_cpu.getSegBase(cpu::DS) + dx;

    std::string str = readDOSString(addr);
    for (uint8_t c : str)
      writeCharToVRAM(c);
    break;
  }
  case 0x0A: { // Buffered Keyboard Input
    uint32_t dx = m_cpu.getReg32(cpu::EDX);
    uint32_t bufAddr = m_cpu.getSegBase(cpu::DS) + dx;
    uint8_t maxLen = m_memory.read8(bufAddr); // First byte = max chars
    uint8_t count = 0;

    while (count < maxLen) {
      // Wait for a key
      while (!m_kbd || !m_kbd->hasKey()) {
        if (m_pollInput) m_pollInput();
        if (m_idleCallback)
          m_idleCallback();
        else if (!m_kbd || !m_kbd->hasKey())
          std::this_thread::sleep_for(std::chrono::milliseconds(1));
      }

      auto [ascii, scancode] = m_kbd->popKey();

      if (ascii == 0 && scancode != 0)
        continue; // Skip extended keys

      if (ascii == 0x03) { // Ctrl-C
        break;
      }

      if (ascii == 0x0D) { // Enter
        writeCharToVRAM(0x0D);
        writeCharToVRAM(0x0A);
        break;
      }

      if (ascii == 0x08) { // Backspace
        if (count > 0) {
          count--;
          writeCharToVRAM(0x08);
          writeCharToVRAM(' ');
          writeCharToVRAM(0x08);
        }
        continue;
      }

      if (ascii >= 0x20 && ascii < 0x7F) {
        m_memory.write8(bufAddr + 2 + count, ascii);
        count++;
        writeCharToVRAM(ascii);
      }
    }

    m_memory.write8(bufAddr + 1, count);    // Actual chars read
    m_memory.write8(bufAddr + 2 + count, 0x0D); // CR terminator
    LOG_DOS("DOS: Buffered Input (", (int)count, " chars, max=", (int)maxLen, ")");
    break;
  }
  case 0x0B: { // Get Stdin Status
    if (m_kbd && !m_kbd->hasKey() && m_pollInput) {
      m_pollInput();
    }
    const bool hasKey = (m_kbd && m_kbd->hasKey());
    m_cpu.setReg8(cpu::AL, hasKey ? 0xFF : 0x00);
    if (m_idleCallback) {
      m_idleCallback();
    }
    if (!hasKey && m_kbd && m_kbd->hasKey()) {
      m_cpu.setReg8(cpu::AL, 0xFF);
    }
    break;
  }
  case 0x0C: { // Flush Buffer and Read
    if (m_kbd) {
      while (m_kbd->hasKey())
        m_kbd->popKey();
    }
    uint8_t subFunc = m_cpu.getReg8(cpu::AL);
    if (subFunc == 0x01 || subFunc == 0x06 || subFunc == 0x07 ||
        subFunc == 0x08 || subFunc == 0x0A) {
      m_cpu.setReg8(cpu::AH, subFunc);
      handleDOSService();
    }
    break;
  }
  case 0x1A: { // Set DTA
    uint16_t ds = m_cpu.getSegReg(cpu::DS);
    uint16_t dx = m_cpu.getReg16(cpu::DX);
    m_dtaPtr = (static_cast<uint32_t>(ds) << 16) | dx;
    LOG_DOS("DOS: Set DTA to ", std::hex, ds, ":", dx);
    break;
  }
  case 0x2A: { // Get System Date
    const ClockReading now = readClock();
    m_cpu.setReg16(cpu::CX, static_cast<uint16_t>(now.dateTime.year));
    m_cpu.setReg8(cpu::DH, static_cast<uint8_t>(now.dateTime.month));
    m_cpu.setReg8(cpu::DL, static_cast<uint8_t>(now.dateTime.day));
    m_cpu.setReg8(cpu::AL, static_cast<uint8_t>(now.weekday)); // 0 = Sunday
    break;
  }
  case 0x2B: { // Set System Date: CX=year, DH=month, DL=day
    const int year = m_cpu.getReg16(cpu::CX);
    const int month = m_cpu.getReg8(cpu::DH);
    const int day = m_cpu.getReg8(cpu::DL);
    if (year < 1980 || year > 2099 || !isValidDate(year, month, day)) {
      m_cpu.setReg8(cpu::AL, 0xFF);
      break;
    }
    readClock(); // consume a pending midnight flag first
    setDate(year, month, day);
    if (m_rtc) {
      CivilDateTime rtc = m_rtc->dateTime();
      rtc.year = year;
      rtc.month = month;
      rtc.day = day;
      m_rtc->setDateTime(rtc);
    }
    m_cpu.setReg8(cpu::AL, 0);
    LOG_DOS("DOS: Set Date ", year, "-", month, "-", day);
    break;
  }
  case 0x50: { // Set Current PSP
    uint16_t pspVal = m_cpu.getReg16(cpu::BX);
    m_currentPSPValue = pspVal;
    if (m_dpmi && m_dpmi->isActive() && (m_cpu.getCR(0) & 1)) {
      uint32_t base = m_dpmi->getSelectorBase(pspVal);
      if (base != 0) {
        m_pspSegment = static_cast<uint16_t>(base >> 4);
      } else {
        m_pspSegment = pspVal;
      }
    } else {
      m_pspSegment = pspVal;
    }
    LOG_DOS("DOS: Set Current PSP to 0x", std::hex, pspVal, " (segment 0x", m_pspSegment, ")");
    break;
  }
  case 0x66: { // Get/Set global code page
    if (m_cpu.getReg8(cpu::AL) == 0x01) {
      m_cpu.setReg16(cpu::BX, 437); // active code page
      m_cpu.setReg16(cpu::DX, 437); // system code page
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    } else if (m_cpu.getReg8(cpu::AL) == 0x02 && m_cpu.getReg16(cpu::BX) == 437) {
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    } else {
      m_cpu.setReg16(cpu::AX, 0x01); // function not supported
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
    }
    break;
  }
  case 0x63: { // DBCS lead-byte table (AL=00h) / interim console flag
    if (m_cpu.getReg8(cpu::AL) == 0x00) {
      // No double-byte character set: DS:SI -> empty table (0000h),
      // kept in the DOS data segment next to the List of Lists.
      constexpr uint16_t kDbcsTableOff = 0x01FC;
      m_memory.write16((static_cast<uint32_t>(kListOfListsSeg) << 4) +
                           kDbcsTableOff, 0);
      m_cpu.setSegReg(cpu::DS, kListOfListsSeg);
      m_cpu.setReg16(cpu::SI, kDbcsTableOff);
      m_cpu.setReg8(cpu::AL, 0x00);
    } else {
      m_cpu.setReg8(cpu::DL, 0x00);
    }
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    break;
  }
  case 0x60: { // Truename: canonicalize a path (DS:SI -> ES:DI, 128 bytes)
    const uint32_t src = m_cpu.getSegBase(cpu::DS) + m_cpu.getReg16(cpu::SI);
    const uint32_t dst = m_cpu.getSegBase(cpu::ES) + m_cpu.getReg16(cpu::DI);
    std::string in = readFilename(src);
    std::string out = canonicalDosPath(in);
    if (out.empty()) {
      m_cpu.setReg16(cpu::AX, 0x0F); // invalid drive
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      break;
    }
    if (out.size() > 127)
      out.resize(127);
    for (size_t i = 0; i < out.size(); ++i)
      m_memory.write8(dst + static_cast<uint32_t>(i), static_cast<uint8_t>(out[i]));
    m_memory.write8(dst + static_cast<uint32_t>(out.size()), 0);
    m_cpu.setReg16(cpu::AX, 0);
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    LOG_DOS("DOS: Truename '", in, "' -> '", out, "'");
    break;
  }
  case 0x51:   // Get Current PSP (undocumented)
  case 0x62: { // Get Current PSP
    if (m_dpmi && m_dpmi->isActive() && (m_cpu.getCR(0) & 1)) {
      uint16_t val = m_currentPSPValue;
      if (!(val & 0x04)) {
        val = m_dpmi->getPSPSelector();
      }
      m_cpu.setReg16(cpu::BX, val);
      LOG_DOS("DOS: Get Current PSP (PM) -> 0x", std::hex, val);
    } else {
      m_cpu.setReg16(cpu::BX, m_pspSegment);
      LOG_DOS("DOS: Get Current PSP -> 0x", std::hex, m_pspSegment);
    }
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    break;
  }
  case 0x2F: { // Get DTA Address
    uint16_t ds = static_cast<uint16_t>(m_dtaPtr >> 16);
    uint16_t bx = static_cast<uint16_t>(m_dtaPtr & 0xFFFF);
    m_cpu.setSegReg(cpu::ES, ds);
    m_cpu.setReg16(cpu::BX, bx);
    LOG_DOS("DOS: Get DTA -> ", std::hex, ds, ":", bx);
    break;
  }
  case 0x25: { // Set Interrupt Vector
    uint8_t intNum = m_cpu.getReg8(cpu::AL);
    uint16_t ds = m_cpu.getSegReg(cpu::DS);
    uint16_t dx = m_cpu.getReg16(cpu::DX);
    // Write vector
    m_memory.write16(intNum * 4, dx);
    m_memory.write16(intNum * 4 + 2, ds);
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    LOG_DOS("DOS: Set INT vector 0x", std::hex, (int)intNum, " to ", ds, ":",
            dx);
    break;
  }
  case 0x35: { // Get Interrupt Vector
    uint8_t intNum = m_cpu.getReg8(cpu::AL);
    uint16_t seg = m_memory.read16(intNum * 4 + 2);
    uint16_t off = m_memory.read16(intNum * 4);

    m_cpu.setSegReg(cpu::ES, seg);
    m_cpu.setReg16(cpu::BX, off);
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    LOG_DOS("DOS: Get INT vector 0x", std::hex, (int)intNum, " -> ", seg, ":",
            off);
    break;
  }

  case 0x29: { // Parse Filename into FCB
    // Input:  AL = parse flags, DS:SI -> source string, ES:DI -> FCB
    // Output: AL = 0x00 (no wildcards) or 0xFF (wildcards found)
    //         DS:SI points past parsed filename, ES:DI filled FCB
    uint8_t flags = m_cpu.getReg8(cpu::AL);
    uint32_t srcAddr = m_cpu.getSegBase(cpu::DS) + m_cpu.getReg16(cpu::SI);
    uint32_t fcbAddr = m_cpu.getSegBase(cpu::ES) + m_cpu.getReg16(cpu::DI);

    // Read source string NUL-terminated (max 128 bytes to be safe)
    std::string src;
    src.reserve(128);
    for (uint32_t i = 0; i < 128; ++i) {
      uint8_t ch = m_memory.read8(srcAddr + i);
      if (ch == 0) break;
      src.push_back(static_cast<char>(ch));
    }

    size_t pos = 0;
    bool hasWildcards = false;

    // Skip leading separators if flag bit 0 is set
    if (flags & 0x01) {
      while (pos < src.size() &&
             (src[pos] == ' ' || src[pos] == '\t' ||
              src[pos] == ':' || src[pos] == ';' ||
              src[pos] == ',' || src[pos] == '=' ||
              src[pos] == '+'))
        ++pos;
    }

    // Parse optional drive letter (e.g., "C:" or "A:")
    uint8_t driveByte = 0;
    if (pos + 1 < src.size() && src[pos + 1] == ':') {
      char driveLetter = static_cast<char>(std::toupper(static_cast<unsigned char>(src[pos])));
      if (driveLetter >= 'A' && driveLetter <= 'Z') {
        driveByte = static_cast<uint8_t>(driveLetter - 'A' + 1);
        pos += 2; // skip "X:"
      }
    }

    // Parse filename (up to 8 chars)
    std::string name(8, ' ');
    size_t nameIdx = 0;
    while (pos < src.size() && nameIdx < 8) {
      char ch = static_cast<char>(std::toupper(static_cast<unsigned char>(src[pos])));
      if (ch == '.') break; // extension follows
      // Common filename terminators
      if (ch == ' ' || ch == '\t' || ch == '/' || ch == '\\' ||
          ch == ':' || ch == ';' || ch == ',' || ch == '=' ||
          ch == '+' || ch == '\0')
        break;
      // Check for wildcards
      if (ch == '*' || ch == '?') hasWildcards = true;
      // '*' in filename means fill rest with '?'
      if (ch == '*') {
        while (nameIdx < 8) name[nameIdx++] = '?';
        ++pos; // skip the '*'
        // Skip any further name characters; a following '.' is left in
        // place so the extension parser below picks it up.
        while (pos < src.size() && src[pos] != '.' && src[pos] != ' ' &&
               src[pos] != '\t' && src[pos] != '/' && src[pos] != '\\' &&
               src[pos] != ':' && src[pos] != ';' && src[pos] != ',' &&
               src[pos] != '=' && src[pos] != '+')
          ++pos;
        break;
      }
      name[nameIdx++] = ch;
      ++pos;
    }
    // Names longer than 8 characters are truncated: skip the excess so the
    // extension is still found.
    while (pos < src.size() && src[pos] != '.' && src[pos] != ' ' &&
           src[pos] != '\t' && src[pos] != '/' && src[pos] != '\\' &&
           src[pos] != ':' && src[pos] != ';' && src[pos] != ',' &&
           src[pos] != '=' && src[pos] != '+')
      ++pos;

    // Parse extension (up to 3 chars) if '.' is found
    std::string ext(3, ' ');
    if (pos < src.size() && src[pos] == '.') {
      ++pos; // skip '.'
      size_t extIdx = 0;
      while (pos < src.size() && extIdx < 3) {
        char ch = static_cast<char>(std::toupper(static_cast<unsigned char>(src[pos])));
        if (ch == ' ' || ch == '\t' || ch == '/' || ch == '\\' ||
            ch == ':' || ch == ';' || ch == ',' || ch == '=' ||
            ch == '+' || ch == '\0' || ch == '.')
          break;
        if (ch == '*' || ch == '?') hasWildcards = true;
        if (ch == '*') {
          while (extIdx < 3) ext[extIdx++] = '?';
          ++pos;
          break;
        }
        ext[extIdx++] = ch;
        ++pos;
      }
    }

    // Skip any remaining characters until a terminator
    while (pos < src.size()) {
      char ch = src[pos];
      if (ch == ' ' || ch == '\t' || ch == '/' || ch == '\\' ||
          ch == ':' || ch == ';' || ch == ',' || ch == '=' ||
          ch == '+' || ch == '\0')
        break;
      ++pos;
    }

    // Write FCB (36 bytes).  Flag bits 1-3 mean "only modify this field if
    // it was actually specified in the string" (RBIL INT 21/AH=29h).
    const bool nameSpecified = nameIdx > 0;
    const bool extSpecified = ext != std::string(3, ' ');
    // Offset 0: Drive number
    if (!(flags & 0x02) || driveByte != 0)
      m_memory.write8(fcbAddr + 0x00, driveByte);

    // Offset 1-8: Filename
    if (!(flags & 0x04) || nameSpecified) {
      for (int i = 0; i < 8; ++i)
        m_memory.write8(fcbAddr + 0x01 + i, static_cast<uint8_t>(name[i]));
    }
    // Offset 9-11: Extension
    if (!(flags & 0x08) || extSpecified) {
      for (int i = 0; i < 3; ++i)
        m_memory.write8(fcbAddr + 0x09 + i, static_cast<uint8_t>(ext[i]));
    }
    // Offset 0x0C-0x0D: Current block — zero
    m_memory.write16(fcbAddr + 0x0C, 0);
    // Offset 0x0E-0x0F: Record size — leave as-is (caller sets it)
    // Offset 0x20: Current record — zero
    m_memory.write8(fcbAddr + 0x20, 0);

    // Advance DS:SI past the parsed filename
    m_cpu.setReg16(cpu::SI, static_cast<uint16_t>(
        m_cpu.getReg16(cpu::SI) + static_cast<uint16_t>(pos)));

    // Result: AL = 00h no wildcards, 01h wildcards present,
    // FFh invalid drive specifier.
    uint8_t result = hasWildcards ? 0x01 : 0x00;
    if (driveByte != 0 && m_driveManager &&
        !m_driveManager->isMounted(static_cast<char>('A' + driveByte - 1)))
      result = 0xFF;
    m_cpu.setReg8(cpu::AL, result);
    LOG_DOS("DOS: Parse Filename '", src, "' -> FCB drive=", (int)driveByte,
            " name='", name, "' ext='", ext, "' wild=", hasWildcards);
    break;
  }

  case 0x2E: { // Set/Reset Verify Flag
    uint8_t al = m_cpu.getReg8(cpu::AL);
    m_verifyFlag = (al != 0);
    LOG_DOS("DOS: Set Verify Flag -> ", (int)m_verifyFlag);
    break;
  }
  case 0x54: { // Get Verify Flag
    m_cpu.setReg8(cpu::AL, m_verifyFlag ? 0x01 : 0x00);
    LOG_DOS("DOS: Get Verify Flag -> ", (int)m_verifyFlag);
    break;
  }
  case 0x0D: { // Disk Reset (Flush Buffers)
    // No-op: emulator has no disk cache to flush
    break;
  }
  case 0x0E: // Select Default Drive
  case 0x19: // Get Current Default Drive
  case 0x1B: // Get Allocation Info for Default Drive
  case 0x1C: // Get Allocation Info for Specified Drive
  case 0x1F: // Get DPB for Default Drive
  case 0x32: // Get DPB for Specified Drive
  case 0x36: // Get Free Disk Space
    handleDriveService();
    break;
  case 0x37: { // Get/Set Switch Character
    uint8_t al = m_cpu.getReg8(cpu::AL);
    if (al == 0x00) {
      // Get switch character
      m_cpu.setReg8(cpu::DL, '/');  // Standard DOS switch char
      m_cpu.setReg8(cpu::AL, 0x00); // Success
      LOG_DOS("DOS: Get Switch Character -> '/'");
    } else if (al == 0x01) {
      // Set switch character — accept but ignore
      m_cpu.setReg8(cpu::AL, 0x00);
      LOG_DOS("DOS: Set Switch Character (ignored)");
    } else {
      m_cpu.setReg8(cpu::AL, 0xFF); // Invalid subfunction
    }
    break;
  }
  case 0x38: { // Get Country Dependent Information
    uint16_t dx = m_cpu.getReg16(cpu::DX);
    if (dx != 0xFFFF) {
      uint16_t ds = m_cpu.getSegReg(cpu::DS);
      uint32_t addr = (static_cast<uint32_t>(ds) << 4) + dx;

      // Write 34-byte US country info block
      m_memory.write16(addr + 0x00, 0); // Date format: 0 = MDY
      m_memory.write8(addr + 0x02, '$');
      m_memory.write8(addr + 0x03, 0); // Currency sym
      m_memory.write8(addr + 0x04, 0);
      m_memory.write8(addr + 0x05, 0);
      m_memory.write8(addr + 0x06, 0);
      m_memory.write8(addr + 0x07, ',');
      m_memory.write8(addr + 0x08, 0); // Thousands separator
      m_memory.write8(addr + 0x09, '.');
      m_memory.write8(addr + 0x0A, 0); // Decimal separator
      m_memory.write8(addr + 0x0B, '-');
      m_memory.write8(addr + 0x0C, 0); // Date separator
      m_memory.write8(addr + 0x0D, ':');
      m_memory.write8(addr + 0x0E, 0);  // Time separator
      m_memory.write8(addr + 0x0F, 0);  // Currency format
      m_memory.write8(addr + 0x10, 2);  // Digits after decimal
      m_memory.write8(addr + 0x11, 0);  // Time format: 0 = 12 hour
      m_memory.write32(addr + 0x12, 0); // Case map routine FAR pointer (null)
      m_memory.write8(addr + 0x16, ',');
      m_memory.write8(addr + 0x17, 0); // Data list separator
      for (int i = 0x18; i < 34; ++i)
        m_memory.write8(addr + i, 0); // Reserved

      m_cpu.setReg16(cpu::BX, 1); // US Country Code
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DOS("DOS: Get Country Information (US) at ", std::hex, ds, ":", dx);
    } else {
      m_cpu.setReg16(cpu::BX, 1); // US Country Code
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DOS("DOS: Set Country Code (ignored)");
    }
    break;
  }
  case 0x33: { // Get/Set Ctrl-Break Check State
    uint8_t al = m_cpu.getReg8(cpu::AL);
    if (al == 0x00) {
      // Get current state
      m_cpu.setReg8(cpu::DL, m_ctrlBreakCheck ? 1 : 0);
      LOG_DOS("DOS: Get Ctrl-Break Check -> ", (int)m_ctrlBreakCheck);
    } else if (al == 0x01) {
      // Set state
      m_ctrlBreakCheck = (m_cpu.getReg8(cpu::DL) != 0);
      LOG_DOS("DOS: Set Ctrl-Break Check -> ", (int)m_ctrlBreakCheck);
    } else if (al == 0x05) {
      // Get boot drive
      m_cpu.setReg8(cpu::DL, 3); // C: drive
      LOG_DOS("DOS: Get Boot Drive -> C:");
    } else if (al == 0x06) {
      // Get True DOS Version (DOS 5+)
      m_cpu.setReg8(cpu::BL, 6);    // Major 6
      m_cpu.setReg8(cpu::BH, 22);   // Minor 22
      m_cpu.setReg8(cpu::DL, 0);    // Revision 0
      m_cpu.setReg8(cpu::DH, 0x10); // DOS in HMA
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DOS("DOS: Get True DOS Version -> 6.22");
    }
    break;
  }
  case 0x30: { // Get DOS Version
    LOG_DOS("DOS: Get DOS Version (Reported: 6.22)");
    m_cpu.setReg8(cpu::AL, 6);       // Major 6
    m_cpu.setReg8(cpu::AH, 22);      // Minor 22
    m_cpu.setReg16(cpu::BX, 0xFF00); // OEM
    m_cpu.setReg16(cpu::CX, 0x0000);
    break;
  }
  case 0x44: { // IOCTL
    uint8_t al = m_cpu.getReg8(cpu::AL);
    uint16_t bx = m_cpu.getReg16(cpu::BX);
    if (al == 0x00) { // Get Device Info
      // Return device info word: bit 7=1 means character device
      // (stdin/stdout/stderr)
      uint16_t info = 0;
      auto *slot = handleSlot(bx);
      if (slot && (*slot)->isConsole()) {
        const uint8_t device = (*slot)->device;
        if (device <= 2)
          info = 0x80 | 0x03; // CON: char device, console input and output
        else if (device == 3)
          info = 0x80 | 0x00; // AUX - char device
        else
          info = 0x80 | 0x04; // PRN - char device
      } else if (slot) {
        if ((*slot)->isEMSDevice())
          info = 0x0080; // Character device
        else if ((*slot)->isIsoFile())
          info = static_cast<uint16_t>(0x0040 | ((*slot)->isoDriveIdx & 0x3F));
        else
          // Disk file: bit7=0 (file), bit11=1 (media not removable),
          // bits 5-0 = drive number (0=A:,2=C:).
          info = 0x0802;
      }
      else {
        m_cpu.setReg16(cpu::AX, 0x06); // Invalid handle
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        break;
      }
      m_cpu.setReg16(cpu::DX, info);
      m_cpu.setReg16(cpu::AX, 0x0000); // AX destroyed on success
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DOS("DOS: IOCTL Get Device Info handle=", bx, " info=0x", std::hex,
              info);
    } else if (al == 0x02) { // IOCTL Read from character device
      const uint16_t cx = m_cpu.getReg16(cpu::CX);
      const uint32_t bufAddr =
          m_cpu.getSegBase(cpu::DS) + m_cpu.getReg16(cpu::DX);

      if (!(bx >= 5 && bx - 5 < m_fileHandles.size() &&
            m_fileHandles[bx - 5])) {
        m_cpu.setReg16(cpu::AX, 0x06); // Invalid handle
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        break;
      }

      const auto &fh = m_fileHandles[bx - 5];
      if (!fh->isEMSDevice()) {
        m_cpu.setReg16(cpu::AX, 0x01); // Function not supported
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        LOG_DOS("DOS: IOCTL Read handle=", bx,
                " unsupported for non-device file");
        break;
      }

      if (cx < 6) {
        m_cpu.setReg16(cpu::AX, 0x0D); // Invalid data
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        LOG_DOS("DOS: EMS IOCTL buffer too small, CX=", cx);
        break;
      }

      const uint8_t subfn = m_memory.read8(bufAddr);
      if (subfn == 0x00) {
        m_memory.write16(bufAddr + 0, 0x0025);
        m_memory.write16(bufAddr + 2, kEMSPrivateApiOffset);
        m_memory.write16(bufAddr + 4, kEMSPrivateApiSegment);
        m_cpu.setReg16(cpu::AX, 0x0006);
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
        LOG_DOS("DOS: EMS IOCTL subfn 00h -> API entry ", std::hex,
                kEMSPrivateApiSegment, ":", kEMSPrivateApiOffset);
      } else if (subfn == 0x01) {
        m_memory.write32(bufAddr + 0, kEMSImportRecordPhys);
        m_memory.write8(bufAddr + 4, kEMSImportMajorVersion);
        m_memory.write8(bufAddr + 5, kEMSImportMinorVersion);
        m_cpu.setReg16(cpu::AX, 0x0006);
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
        LOG_DOS("DOS: EMS IOCTL subfn 01h -> import record phys=0x", std::hex,
                kEMSImportRecordPhys);
      } else {
        m_cpu.setReg16(cpu::AX, 0x01); // Function not supported
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        LOG_DOS("DOS: EMS IOCTL subfn=0x", std::hex, (int)subfn,
                " not implemented");
      }
    } else if (al == 0x06) { // Get Input Status
      if (bx <= 2) {
        bool ready = (m_kbd && m_kbd->hasKey());
        m_cpu.setReg8(cpu::AL, ready ? 0xFF : 0x00);
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      } else if (bx == 3) {
        m_cpu.setReg8(cpu::AL, 0x00); // STDAUX not ready
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      } else if (bx == 4) {
        m_cpu.setReg8(cpu::AL, 0xFF); // STDPRN ready
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      } else if (bx >= 5 && bx - 5 < m_fileHandles.size() && m_fileHandles[bx - 5]) {
        auto &fh = m_fileHandles[bx - 5];
        if (fh->isEMSDevice()) {
          m_cpu.setReg8(cpu::AL, 0xFF);
        } else if (fh->isIsoFile()) {
          bool atEof = (fh->isoPos >= fh->isoEntry.size);
          m_cpu.setReg8(cpu::AL, atEof ? 0x00 : 0xFF);
        } else {
          bool atEof = fh->stream.eof();
          m_cpu.setReg8(cpu::AL, atEof ? 0x00 : 0xFF);
        }
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      } else {
        m_cpu.setReg16(cpu::AX, 0x06); // Invalid handle
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      }
    } else if (al == 0x07) { // Get Output Status
      if (bx <= 4) {
        m_cpu.setReg8(cpu::AL, 0xFF); // Always ready
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      } else if (bx >= 5 && bx - 5 < m_fileHandles.size() && m_fileHandles[bx - 5]) {
        m_cpu.setReg8(cpu::AL, 0xFF);
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      } else {
        m_cpu.setReg16(cpu::AX, 0x06); // Invalid handle
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      }
    } else if (al == 0x08) { // Check if Block Device Removable
      uint8_t bl = m_cpu.getReg8(cpu::BL);
      uint8_t drive = (bl == 0) ? (m_currentDrive + 1) : bl;
      if (drive > 26) {
        m_cpu.setReg16(cpu::AX, 0x000F); // Invalid drive
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      } else {
        const bool isCd = m_driveManager && m_driveManager->isCdrom(static_cast<uint8_t>(drive - 1));
        uint16_t fixed = (drive <= 2 || isCd) ? 0x0000 : 0x0001; // A/B/CD-ROM removable, C+ fixed
        m_cpu.setReg16(cpu::AX, fixed);
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      }
    } else if (al == 0x09) { // Check if Block Device Remote
      uint8_t bl = m_cpu.getReg8(cpu::BL);
      uint8_t drive = (bl == 0) ? (m_currentDrive + 1) : bl;
      if (drive > 26) {
        m_cpu.setReg16(cpu::AX, 0x000F);
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      } else {
        const bool isCd = m_driveManager && m_driveManager->isCdrom(static_cast<uint8_t>(drive - 1));
        m_cpu.setReg16(cpu::DX, isCd ? 0x1000 : 0x0802); // Remote/redirector for CD-ROM
        m_cpu.setReg16(cpu::AX, 0x0000);
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      }
    } else {
      // Other IOCTL subfunction - stub as unsupported
      m_cpu.setReg16(cpu::AX, 0x01); // Function not supported
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      LOG_DOS("DOS: IOCTL AL=", (int)al, " not implemented");
    }
    break;
  }
  case 0x6C: { // Extended Open/Create (DOS 4+)
    // DS:SI = name, BL = access/sharing mode, CX = attributes,
    // DL = action: bits 0-3 if file exists (0 fail, 1 open, 2 replace),
    //              bits 4-7 if file is missing (0 fail, 1 create)
    const uint16_t si = m_cpu.getReg16(cpu::SI);
    const uint8_t mode = m_cpu.getReg8(cpu::BL);
    const uint8_t action = m_cpu.getReg8(cpu::DL);
    const std::string name = readFilename(m_cpu.getSegBase(cpu::DS) + si);
    uint8_t cdDriveIdx = 0;
    if (m_driveManager) {
      if (auto cdRel = m_driveManager->resolveCdromPath(name, &cdDriveIdx)) {
        auto iso = m_driveManager->getCdromImage(cdDriveIdx);
        auto entry = iso ? iso->lookup(*cdRel) : std::nullopt;
        if (entry) {
          if ((action & 0x0F) == 0x01 && (mode & 0x03) == 0) {
            m_cpu.setReg8(cpu::AH, 0x3D);
            m_cpu.setReg8(cpu::AL, mode & 0x7F);
            const uint16_t savedDX = m_cpu.getReg16(cpu::DX);
            m_cpu.setReg16(cpu::DX, si);
            handleFileService();
            m_cpu.setReg16(cpu::DX, savedDX);
            if (!(m_cpu.getEFLAGS() & cpu::FLAG_CARRY))
              m_cpu.setReg16(cpu::CX, 1);
          } else {
            m_cpu.setReg16(cpu::AX, (action & 0x0F) == 0 ? 0x50 : 0x05);
            m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
            setExtendedError((action & 0x0F) == 0 ? 0x50 : 0x05, 0x07, 0x04, 0x02);
          }
        } else if ((action & 0xF0) == 0x10) {
          m_cpu.setReg16(cpu::AX, 0x05); // Access denied (read-only)
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
          setExtendedError(0x05, 0x07, 0x04, 0x02);
        } else {
          m_cpu.setReg16(cpu::AX, 0x02);
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
          setExtendedError(0x02, 0x08, 0x03, 0x02);
        }
        break;
      }
    }
    const std::string host = resolvePath(name);
    std::error_code ec;
    const bool exists = !host.empty() && fs::exists(host, ec);
    uint16_t result = 0;
    if (exists) {
      if ((action & 0x0F) == 0x01) {
        m_cpu.setReg8(cpu::AH, 0x3D);
        m_cpu.setReg8(cpu::AL, mode & 0x7F);
        result = 1; // opened
      } else if ((action & 0x0F) == 0x02) {
        m_cpu.setReg8(cpu::AH, 0x3C);
        result = 3; // replaced
      } else {
        m_cpu.setReg16(cpu::AX, 0x50); // file exists
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        setExtendedError(0x50, 0x0C, 0x03, 0x02);
        break;
      }
    } else if ((action & 0xF0) == 0x10) {
      m_cpu.setReg8(cpu::AH, 0x3C);
      result = 2; // created
    } else {
      m_cpu.setReg16(cpu::AX, 0x02); // file not found
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x02, 0x08, 0x03, 0x02);
      break;
    }
    const uint16_t savedDX = m_cpu.getReg16(cpu::DX);
    m_cpu.setReg16(cpu::DX, si);
    handleFileService();
    m_cpu.setReg16(cpu::DX, savedDX);
    if (!(m_cpu.getEFLAGS() & cpu::FLAG_CARRY))
      m_cpu.setReg16(cpu::CX, result);
    break;
  }
  case 0x3C: // Create File
  case 0x3D: // Open File
  case 0x3E: // Close File
  case 0x3F: // Read File/Device
  case 0x40: // Write File/Device
  case 0x41: // Delete File
  case 0x42: // Move File Pointer
  case 0x43: // Get/Set File Attributes
  case 0x45: // Duplicate File Handle
  case 0x46: // Force Duplicate File Handle (Redirect Handle)
  case 0x56: // Rename File
  case 0x57: // Get/Set File Date and Time
  case 0x5A: // Create Temporary File
  case 0x5B: // Create New File
  case 0x68: // Commit File
  case 0x6A: // Commit File (duplicate)
    handleFileService();
    break;
  case 0x4B: { // Exec
    uint8_t mode = m_cpu.getReg8(cpu::AL);
    uint32_t dx = m_cpu.getReg32(cpu::EDX);
    std::string filename =
        resolvePath(readFilename(m_cpu.getSegBase(cpu::DS) + dx));
    LOG_DOS("DOS: Exec '", filename, "' mode ", (int)mode);

    if (mode == 0) { // Load and execute
      // Read parameter block from ES:BX
      uint32_t paramBlockAddr = m_cpu.getSegBase(cpu::ES) + m_cpu.getReg16(cpu::BX);
      uint16_t envSeg = m_memory.read16(paramBlockAddr);
      // Like DOS, the child always gets its own copy of the environment
      // (the caller's block, or the parent's when ES:BX->env is 0) ending
      // with the child's program name.  DOS/16M (DOS/4GW) opens itself
      // through that name, so the parent's name must not leak through.
      uint16_t parentEnvSeg = envSeg != 0
                                  ? envSeg
                                  : m_memory.read16((m_pspSegment << 4) + 0x2C);
      std::string childName = canonicalDosPath(
          readFilename(m_cpu.getSegBase(cpu::DS) + dx));
      if (childName.empty())
        childName = filename;
      uint16_t childEnvSeg = buildChildEnvironment(parentEnvSeg, childName);
      bool allocatedEnv = childEnvSeg != 0;
      if (!allocatedEnv) {
        LOG_ERROR("DOS: Exec failed: Insufficient memory to allocate child environment block.");
        m_cpu.setReg16(cpu::AX, 0x08); // Insufficient memory
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        break;
      }

      // The child program gets the largest free block
      const uint16_t largestFree = largestFreeBlock();

      uint16_t childSeg = allocateMemory(largestFree, 0xFFFF);
      if (childSeg == 0) {
        LOG_ERROR("DOS: Exec failed: Insufficient memory to allocate child process block.");
        if (allocatedEnv && childEnvSeg != 0) {
          freeMemory(childEnvSeg);
        }
        m_cpu.setReg16(cpu::AX, 0x08); // Insufficient memory
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        break;
      }

      // Finalize child environment ownership
      if (allocatedEnv && childEnvSeg != 0) {
        MCB childEnvMcb = readMCB(childEnvSeg - 1);
        childEnvMcb.owner = childSeg;
        strcpy(childEnvMcb.name, "ENV");
        writeMCB(childEnvSeg - 1, childEnvMcb);
      } else if (childEnvSeg != 0) {
        // If childEnvSeg was explicitly passed, set its owner to childSeg
        MCB envMcb = readMCB(childEnvSeg - 1);
        if (envMcb.type == 'M' || envMcb.type == 'Z') {
          envMcb.owner = childSeg;
          writeMCB(childEnvSeg - 1, envMcb);
        }
      }
      uint32_t cmdTailPtr = m_memory.read32(paramBlockAddr + 2);
      uint16_t cmdTailOffset = cmdTailPtr & 0xFFFF;
      uint16_t cmdTailSeg = cmdTailPtr >> 16;
      uint32_t cmdTailPhys = (static_cast<uint32_t>(cmdTailSeg) << 4) + cmdTailOffset;

      uint8_t cmdTailLen = m_memory.read8(cmdTailPhys);


      std::string args;
      for (uint8_t i = 0; i < cmdTailLen; ++i) {
        args += static_cast<char>(m_memory.read8(cmdTailPhys + 1 + i));
      }
      if (!args.empty() && args[0] == ' ') {
        args = args.substr(1);
      }

      // Recover parent IP, CS, and FLAGS
      uint32_t ssBase = m_cpu.getSegBase(cpu::SS);
      uint32_t currentESP = m_cpu.is32BitStack() ? m_cpu.getReg32(cpu::ESP) : m_cpu.getReg16(cpu::SP);
      
      uint32_t parentEIP = 0;
      uint16_t parentCS = 0;
      uint32_t parentEFLAGS = 0;
      uint32_t parentESP_restored = 0;

      uint16_t currentCS = m_cpu.getSegReg(cpu::CS);
      uint32_t currentEIP = m_cpu.getEIP();
      bool inPM = (m_cpu.getCR(0) & 1);
      bool isInsideStub = false;
      if (inPM) {
        isInsideStub = (currentCS == 0x08 || currentCS == 0x0B) && (currentEIP >= 0xF0000 && currentEIP < 0x100000);
      } else {
        isInsideStub = (currentCS == 0xF000);
      }

      if (!isInsideStub) {
        // HLE shortcut path: registers hold return state directly
        parentEIP = currentEIP;
        parentCS = currentCS;
        parentEFLAGS = m_cpu.getEFLAGS();
        parentESP_restored = currentESP;
      } else {
        // Trap path: read from stack frame (IRET frame currently pushed on stack)
        bool is32 = m_cpu.is32BitCode();
        if (is32) {
          parentEIP = m_memory.read32(ssBase + currentESP);
          parentCS = m_memory.read32(ssBase + currentESP + 4) & 0xFFFF;
          parentEFLAGS = m_memory.read32(ssBase + currentESP + 8);
          parentESP_restored = currentESP + 12;
        } else {
          parentEIP = m_memory.read16(ssBase + currentESP);
          parentCS = m_memory.read16(ssBase + currentESP + 2);
          parentEFLAGS = m_memory.read16(ssBase + currentESP + 4);
          parentESP_restored = currentESP + 6;
        }
      }

      // Save parent state
      ProcessState parent;
      for (int i = 0; i < 8; ++i) {
        parent.regs[i] = m_cpu.getReg32(i);
      }
      parent.regs[cpu::ESP] = parentESP_restored; // Use stack pointer with discarded IRET frame

      for (int i = 0; i < 6; ++i) {
        parent.segRegs[i] = m_cpu.getSegReg(i);
        parent.segBase[i] = m_cpu.getSegBase(i);
      }
      parent.is32BitCode = m_cpu.is32BitCode();
      parent.is32BitStack = m_cpu.is32BitStack();
      parent.eip = parentEIP;
      parent.eflags = parentEFLAGS & ~cpu::FLAG_CARRY; // clear carry flag on restore path
      parent.cr0 = m_cpu.getCR(0);
      parent.gdtr = m_cpu.getGDTR();
      parent.idtr = m_cpu.getIDTR();
      parent.ldtr = m_cpu.getLDTR();
      parent.tr = m_cpu.getTR();
      parent.ldtrSelector = m_cpu.getLDTRSelector();
      parent.trSelector = m_cpu.getTRSelector();
      parent.hleStack = m_cpu.getHLEStack();

      parent.pspSegment = m_pspSegment;
      parent.currentPSPValue = m_currentPSPValue;
      parent.dtaPtr = m_dtaPtr;
      parent.programPath = m_programPath;
      parent.m_neAlignShift = m_neAlignShift;
      parent.m_neInitialLoadSegment = m_neInitialLoadSegment;
      parent.m_neSegments = m_neSegments;
      parent.m_fbovOverlays = m_fbovOverlays;
      parent.fileHandlesCount = m_fileHandles.size();

      parent.currentDir = m_currentDir;
      parent.dosCurrentDir = m_dosCurrentDir;
      parent.childMemorySeg = childSeg;
      parent.childEnvSeg = childEnvSeg;

      // Load the child process
      ProgramLoader loader(m_cpu, m_memory, m_himem.get());
      bool loaded = false;
      std::string lowerFilename = filename;
      std::transform(lowerFilename.begin(), lowerFilename.end(), lowerFilename.begin(), ::tolower);
      if (lowerFilename.length() >= 4 && lowerFilename.substr(lowerFilename.length() - 4) == ".com") {
        loaded = loader.loadCOM(filename, childSeg, *this, args, childEnvSeg);
      } else {
        loaded = loader.loadEXE(filename, childSeg, *this, args, false, childEnvSeg);
      }

      if (loaded) {
        // Child PSP parent pointer update
        uint32_t pspPhys = (static_cast<uint32_t>(childSeg) << 4);
        m_memory.write16(pspPhys + 0x16, parent.pspSegment);

        // Push parent state
        m_processStack.push_back(parent);
        m_stdHandleStack.push_back(m_stdHandles); // the child inherits them

        // Setup child environment
        m_pspSegment = childSeg;
        m_currentPSPValue = childSeg;
        m_dtaPtr = (static_cast<uint32_t>(childSeg) << 16) | 0x80;

        m_execTriggered = true;

        // Clear Carry flag in CPU registers
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
        LOG_INFO("DOS: Exec child process '", filename, "' successfully loaded at segment 0x", std::hex, childSeg);
      } else {
        LOG_ERROR("DOS: Exec child process '", filename, "' failed to load.");
        freeMemory(childSeg);
        m_cpu.setReg16(cpu::AX, 0x02); // File not found / general load error
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      }
    } else {
      LOG_WARN("DOS: Exec mode ", (int)mode, " not supported");
      m_cpu.setReg16(cpu::AX, 0x01); // Invalid function
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
    }
    break;
  }
  case 0x2C: { // Get System Time
    const ClockReading now = readClock();
    m_cpu.setReg8(cpu::CH, static_cast<uint8_t>(now.dateTime.hour));
    m_cpu.setReg8(cpu::CL, static_cast<uint8_t>(now.dateTime.minute));
    m_cpu.setReg8(cpu::DH, static_cast<uint8_t>(now.dateTime.second));
    m_cpu.setReg8(cpu::DL, static_cast<uint8_t>(now.hundredths));
    break;
  }
  case 0x2D: { // Set System Time: CH=hour, CL=minute, DH=second, DL=1/100
    const int hour = m_cpu.getReg8(cpu::CH);
    const int minute = m_cpu.getReg8(cpu::CL);
    const int second = m_cpu.getReg8(cpu::DH);
    const int hundredths = m_cpu.getReg8(cpu::DL);
    if (!isValidTime(hour, minute, second) || hundredths > 99) {
      m_cpu.setReg8(cpu::AL, 0xFF);
      break;
    }
    readClock(); // a pending midnight still advances the date
    const uint64_t cs = static_cast<uint64_t>(hour) * 360'000 +
                        static_cast<uint64_t>(minute) * 6'000 +
                        static_cast<uint64_t>(second) * 100 +
                        static_cast<uint64_t>(hundredths);
    // A tick is ~5.5/100 s: round up so the time read back is never
    // earlier than the time just set.
    m_memory.write32(0x46C, static_cast<uint32_t>(
                                (cs * kBiosTicksPerDay + 8'639'999) / 8'640'000));
    m_memory.write8(0x470, 0);
    if (m_rtc) {
      CivilDateTime rtc = m_rtc->dateTime();
      rtc.hour = hour;
      rtc.minute = minute;
      rtc.second = second;
      m_rtc->setDateTime(rtc);
    }
    m_cpu.setReg8(cpu::AL, 0);
    LOG_DOS("DOS: Set Time ", hour, ":", minute, ":", second, ".", hundredths);
    break;
  }
  case 0x67: { // Set Handle Count
    uint16_t handleCount = m_cpu.getReg16(cpu::BX);
    if (m_pspSegment != 0) {
      uint32_t pspAddr = static_cast<uint32_t>(m_pspSegment) << 4;
      m_memory.write16(pspAddr + 0x32, handleCount);
      if (handleCount <= 20) {
        m_memory.write16(pspAddr + 0x34, 0x0018);
        m_memory.write16(pspAddr + 0x36, m_pspSegment);
      }
    }
    m_cpu.setReg16(cpu::AX, 0);
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    LOG_DOS("DOS: Set Handle Count -> ", std::dec, handleCount);
    break;
  }

  case 0x31: { // Terminate and Stay Resident (TSR)
    uint8_t al = m_cpu.getReg8(cpu::AL);
    uint16_t dx = m_cpu.getReg16(cpu::DX);
    terminateProcess(al, 3, dx);
    break;
  }
  case 0x4C: { // Terminate with return code
    uint8_t al = m_cpu.getReg8(cpu::AL);
    terminateProcess(al);
    break;
  }
  case 0x4D: { // Get Return Code
    m_cpu.setReg8(cpu::AL, m_lastChildExitCode);
    m_cpu.setReg8(cpu::AH, m_lastChildExitType);
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    LOG_DOS("DOS: Get Return Code -> AL=0x", std::hex, (int)m_lastChildExitCode,
            " AH=0x", (int)m_lastChildExitType);
    break;
  }
  case 0x48: // Allocate Memory
  case 0x49: // Free Memory
  case 0x4A: // Resize Block
  case 0x58: // Get/Set Allocation Strategy
    LOG_DEBUG("DOS: Memory management AH=0x", std::hex, (int)ah, " ES=0x",
              m_cpu.getSegReg(cpu::ES), " BX=0x", m_cpu.getReg16(cpu::BX));
    handleMemoryManagement();
    break;
  case 0x71:
    m_cpu.setReg16(cpu::AX, 0x7100);
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
    LOG_DOS("DOS: LFN AX=0x", std::hex, m_cpu.getReg16(cpu::AX),
            " not supported");
    break;

  case 0x39: // Create Directory (mkdir)
  case 0x3A: // Remove Directory (rmdir)
  case 0x3B: // Change Directory (chdir)
  case 0x47: // Get Current Directory
    handleDirectoryService();
    break;
  case 0x4E: // Find First
  case 0x4F: // Find Next
    handleDirectorySearch();
    break;
  case 0x34: { // Get InDOS flag address
    // Return ES:BX pointing to the InDOS flag (1 byte)
    // We'll put it at a static location in the BIOS data area or similar.
    m_cpu.setSegReg(cpu::ES, 0x0070);
    m_cpu.setReg16(cpu::BX, 0x0010);
    m_memory.write8(0x0710, 0); // InDOS = 0
    LOG_DOS("DOS: Get InDOS flag at 0070:0010");
    break;
  }
  case 0x52: { // "Get List of Lists" (SYSVARS)
      initializeDOSListOfLists(m_memory, FIRST_MCB_SEGMENT);
  if (m_mscdex) {
    m_mscdex->initializeDeviceHeader();
  }
      m_cpu.setSegReg(cpu::ES, kListOfListsSeg);
      m_cpu.setReg16(cpu::BX, kListOfListsOff);
      LOG_DOS("DOS: Get List of Lists at ", std::hex, kListOfListsSeg, ":",
        kListOfListsOff, " (First MCB: ", FIRST_MCB_SEGMENT, ")");
    break;
  }
  case 0x59: { // Get Extended Error Information
    m_cpu.setReg16(cpu::AX, m_lastErrorCode);
    m_cpu.setReg8(cpu::BH, m_lastErrorClass);
    m_cpu.setReg8(cpu::BL, m_lastErrorAction);
    m_cpu.setReg8(cpu::CH, m_lastErrorLocus);
    m_cpu.setReg8(cpu::CL, 0); // No volume label pointer
    m_cpu.setSegReg(cpu::ES, 0);
    m_cpu.setReg16(cpu::DI, 0);
    m_cpu.setReg16(cpu::DX, 0);
    m_cpu.setReg16(cpu::SI, 0);
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    LOG_DOS("DOS: Get Extended Error -> AX=0x", std::hex, m_lastErrorCode,
            " BH=0x", (int)m_lastErrorClass, " BL=0x", (int)m_lastErrorAction,
            " CH=0x", (int)m_lastErrorLocus);
    break;
  }
  case 0x5D: { // Swappable Data Area / Extended Error
    uint8_t al = m_cpu.getReg8(cpu::AL);
    if (al == 0x06) {
      // Get Address of DOS Swappable Data Area
      if (m_dpmi && m_dpmi->isActive() && (m_cpu.getCR(0) & 1)) {
        m_cpu.setSegReg(cpu::DS, m_dpmi->getSDASelector());
      } else {
        m_cpu.setSegReg(cpu::DS, 0x0070);
      }
      m_cpu.setReg16(cpu::SI, 0x000F);
      m_memory.write16(0x071F, m_pspSegment);
      m_cpu.setReg16(cpu::CX, 0x80); // swappable size
      m_cpu.setReg16(cpu::DX, 0x18); // always swap size
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY); // clear CF
      LOG_DOS("DOS: Get Swappable Data Area Address -> DS:000F (PSP at physical 0x071F = 0x", std::hex, m_pspSegment, ")");
    } else if (al == 0x0A) {
      // Set Extended Error Info (stub)
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY); // clear CF
      LOG_DOS("DOS: Set Extended Error Info (stubbed)");
    } else {
      m_cpu.setReg16(cpu::AX, 0x0001); // Invalid function
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY); // set CF
      LOG_WARN("DOS: Unknown INT 21h AH=5Dh AL=0x", std::hex, (int)al);
    }
    break;
  }
  default:
    LOG_WARN("DOS: Unknown INT 21h function AH=0x", std::hex, (int)ah);
    m_cpu.setReg16(cpu::AX, 0x0001); // Invalid function
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY); // set CF
    break;
  }
}
void DOS::terminateProcess(uint8_t exitCode, uint8_t exitType, uint16_t residentParas) {
  LOG_INFO("DOS: Process terminated with exit code ", (int)exitCode, " exitType ", (int)exitType);

  if (!m_processStack.empty()) {
    ProcessState parent = m_processStack.back();
    m_processStack.pop_back();

    m_lastChildExitCode = exitCode;
    m_lastChildExitType = exitType;

    // Free child process memory or resize TSR block
    if (parent.childMemorySeg != 0) {
      if (exitType == 3) {
        resizeTSRBlock(parent.childMemorySeg, residentParas);
      } else {
        // Free all child-owned MCBs before the main block (DPMI may have
        // allocated additional memory blocks via INT 31h AX=0100h).
        uint16_t current = FIRST_MCB_SEGMENT;
        while (true) {
          MCB mcb = readMCB(current);
          if (mcb.owner == parent.childMemorySeg) {
            freeMemory(current + 1);
            current = FIRST_MCB_SEGMENT;
            continue;
          }
          if (mcb.type == 'Z') break;
          uint32_t next = static_cast<uint32_t>(current) + mcb.size + 1;
          if (next > 0xFFFF || next > LAST_PARA) break;
          current = static_cast<uint16_t>(next);
        }

        // Free child's environment block using saved segment (not PSP:0x2C,
        // which DPMI may have overwritten with a PM selector).
        // (The sweep above already released it when it is still owned by
        // the child.)
        if (parent.childEnvSeg != 0 &&
            readMCB(parent.childEnvSeg - 1).owner != 0) {
          freeMemory(parent.childEnvSeg);
        }
        if (readMCB(parent.childMemorySeg - 1).owner != 0)
          freeMemory(parent.childMemorySeg);
      }
    }

    // The parent's standard handles (the child may have redirected its own)
    if (!m_stdHandleStack.empty()) {
      m_stdHandles = m_stdHandleStack.back();
      m_stdHandleStack.pop_back();
    }

    // Clean up file handles opened by the child
    while (m_fileHandles.size() > parent.fileHandlesCount) {
      auto &fh = m_fileHandles.back();
      if (fh && !fh->isEMSDevice()) {
        fh->stream.close();
      }
      m_fileHandles.pop_back();
    }

    // Restore parent CPU registers
    for (int i = 0; i < 8; ++i) {
      m_cpu.setReg32(i, parent.regs[i]);
    }
    for (int i = 0; i < 6; ++i) {
      m_cpu.setSegReg(i, parent.segRegs[i]);
      m_cpu.setSegBase(i, parent.segBase[i]);
    }
    m_cpu.setIs32BitCode(parent.is32BitCode);
    m_cpu.setIs32BitStack(parent.is32BitStack);
    m_cpu.setEIP(parent.eip);
    m_cpu.setEFLAGS(parent.eflags & ~cpu::FLAG_CARRY); // clear carry
    m_cpu.setCR(0, parent.cr0);
    m_cpu.setGDTR(parent.gdtr);
    m_cpu.setIDTR(parent.idtr);
    m_cpu.setLDTR(parent.ldtr);
    m_cpu.setTR(parent.tr);
    m_cpu.setLDTRSelector(parent.ldtrSelector);
    m_cpu.setTRSelector(parent.trSelector);

    // Restore HLE stack
    m_cpu.setHLEStack(parent.hleStack);

    // Restore DOS state
    m_pspSegment = parent.pspSegment;
    m_currentPSPValue = parent.currentPSPValue;
    m_dtaPtr = parent.dtaPtr;
    m_programPath = parent.programPath;
    m_neAlignShift = parent.m_neAlignShift;
    m_neInitialLoadSegment = parent.m_neInitialLoadSegment;
    m_neSegments = parent.m_neSegments;
    m_fbovOverlays = parent.m_fbovOverlays;

    // Restore working directories
    m_currentDir = parent.currentDir;
    m_dosCurrentDir = parent.dosCurrentDir;

    LOG_INFO("DOS: Restored parent process CS:EIP=", std::hex, m_cpu.getSegReg(cpu::CS), ":", m_cpu.getEIP(),
             " PSP=0x", m_pspSegment);
    m_parentRestored = true;

    // Reset DPMI after parent is fully restored.
    // For normal exit: full reset (clear LDT, memory blocks, etc.).
    // For TSR exit: just clear the active flag so the parent can
    // make a fresh DPMI entry via INT 2Fh 1687h → handleEntry.
    // DPMI memory blocks (0501h allocations) loaded by the TSR child
    // are preserved so the parent can map them with new descriptors.
    if (m_dpmi) {
      if (exitType != 3) {
        m_dpmi->reset();
      } else {
        m_dpmi->clearActiveFlag();
      }
    }
  } else {
    m_terminated = true;
    m_exitCode = exitCode;
  }
}

void DOS::resizeTSRBlock(uint16_t segment, uint16_t requested) {
  uint16_t mcbSeg = segment - 1;
  MCB mcb = readMCB(mcbSeg);

  if (mcb.size >= requested) { // Shrink
    if (mcb.size > requested + 1) {
      // Compute the size of the new free block
      uint16_t freeSize = mcb.size - requested - 1;
      uint8_t  freeType = mcb.type; // inherit 'M' or 'Z'

      // Merge with the following block if it is also free
      uint16_t newFreeSeg = static_cast<uint16_t>(mcbSeg + requested + 1);
      if (freeType == 'M') {
        uint16_t afterSeg = static_cast<uint16_t>(newFreeSeg + freeSize + 1);
        if (afterSeg <= LAST_PARA) {
          MCB afterMcb = readMCB(afterSeg);
          if (afterMcb.owner == 0) {
            freeSize = static_cast<uint16_t>(freeSize + 1 + afterMcb.size);
            freeType = afterMcb.type;
          }
        }
      }

      MCB next;
      next.type = freeType;
      next.owner = 0;
      next.size = freeSize;

      mcb.type = 'M';
      mcb.size = requested;

      writeMCB(mcbSeg, mcb);
      writeMCB(newFreeSeg, next);
    }
    // Update the program's top paragraph in its PSP (offset 0x02)
    m_memory.write16((static_cast<uint32_t>(segment) << 4) + 0x02,
                     static_cast<uint16_t>(segment + requested));
    LOG_INFO("DOS: Shrunk TSR segment ", std::hex, segment, " to ", requested, " paras");
  } else {
    LOG_WARN("DOS: TSR requested expansion of segment ", std::hex, segment, " from ", mcb.size, " to ", requested, " paras; keeping current size");
  }
}

std::string DOS::readDOSString(uint32_t address) {
  std::string result;
  while (true) {
    uint8_t c = m_memory.read8(address++);
    if (c == '$' || result.length() > 255)
      break; // DOS strings end with '$'
    result += (char)c;
  }
  return result;
}

std::string DOS::readFilename(uint32_t address) {
  std::string result;
  while (true) {
    uint8_t c = m_memory.read8(address++);
    if (c == 0 || result.length() > 255)
      break;
    result += (char)c;
  }
  return result;
}

// Like DOS, a new handle takes the lowest free number (C runtimes keep
// fixed tables of 20 handles and treat larger numbers as errors).
uint16_t DOS::storeHandle(std::shared_ptr<FileHandle> fh) {
  for (size_t i = 0; i < m_fileHandles.size(); ++i) {
    if (!m_fileHandles[i]) {
      m_fileHandles[i] = std::move(fh);
      return static_cast<uint16_t>(i + 5);
    }
  }
  m_fileHandles.push_back(std::move(fh));
  return static_cast<uint16_t>(m_fileHandles.size() - 1 + 5);
}

void DOS::setProgramDir(const std::string &programPath) {
  fs::path p = fs::absolute(programPath);
  m_programPath = p.string();
  m_currentDir = p.parent_path().string();
  fs::path progDir = p.parent_path();
  // A C: drive mounted with --mount that contains the program keeps its
  // root; the current directory becomes the program's directory below it.
  // Otherwise the drive root is the parent of the program directory and the
  // DOS current directory is the program directory's name.
  bool insideMountedC = false;
  std::string dirName;
  if (m_driveManager && m_driveManager->isMounted('C')) {
    const fs::path root =
        fs::weakly_canonical(fs::absolute(m_driveManager->getHostPath('C')));
    const fs::path rel = fs::weakly_canonical(progDir).lexically_relative(root);
    if (!rel.empty() && *rel.begin() != "..") {
      insideMountedC = true;
      m_hostRootDir = root.string();
      if (rel != ".") {
        dirName = rel.generic_string();
        std::replace(dirName.begin(), dirName.end(), '/', '\\');
      }
    }
  }
  if (!insideMountedC) {
    m_hostRootDir = progDir.parent_path().string();
    if (m_hostRootDir.empty())
      m_hostRootDir = progDir.string();
    dirName = progDir.filename().string();
  }
  std::transform(dirName.begin(), dirName.end(), dirName.begin(), ::toupper);
  m_dosCurrentDir = dirName;
  LOG_INFO("DOS: Working directory set to '", m_currentDir, "'");
  LOG_INFO("DOS: Drive root = '", m_hostRootDir, "', DOS dir = '",
           m_dosCurrentDir, "'");

  // Update DriveManager if available
  if (m_driveManager) {
    char driveLetter = 'C';
    if (!m_driveManager->isMounted(driveLetter)) {
      m_driveManager->mount(driveLetter, m_hostRootDir, "MS-DOS_622");
    }
    m_driveManager->setCurrentDrive(driveLetter);
    m_driveManager->setCurrentDir(driveLetter, m_dosCurrentDir);
  }
}

std::string DOS::canonicalDosPath(const std::string &in) const {
  char drive = m_driveManager ? m_driveManager->getCurrentDriveLetter() : 'C';
  std::string rest = in;
  if (in.size() >= 2 && in[1] == ':' &&
      std::isalpha(static_cast<unsigned char>(in[0]))) {
    drive = static_cast<char>(std::toupper(static_cast<unsigned char>(in[0])));
    rest = in.substr(2);
  }
  if (m_driveManager && !m_driveManager->isMounted(drive)) {
    return {};
  }
  for (auto &c : rest)
    c = (c == '/') ? '\\'
                   : static_cast<char>(std::toupper(static_cast<unsigned char>(c)));
  if (rest.empty() || rest[0] != '\\') {
    std::string cwd = m_driveManager ? m_driveManager->getCurrentDir(drive)
                                     : m_dosCurrentDir;
    rest = "\\" + cwd + (cwd.empty() ? "" : "\\") + rest;
  }
  // Collapse "." and ".." components
  std::vector<std::string> parts;
  std::string comp;
  auto flush = [&]() {
    if (comp == "..") {
      if (!parts.empty())
        parts.pop_back();
    } else if (!comp.empty() && comp != ".") {
      parts.push_back(comp);
    }
    comp.clear();
  };
  for (char c : rest) {
    if (c == '\\')
      flush();
    else
      comp += c;
  }
  flush();
  std::string out = std::string(1, drive) + ":\\";
  for (size_t i = 0; i < parts.size(); ++i)
    out += (i ? "\\" : "") + parts[i];
  return out;
}

uint16_t DOS::buildEnvironment(const std::vector<std::string> &vars,
                               const std::string &programName) {
  std::vector<uint8_t> block;
  for (const auto &v : vars) {
    block.insert(block.end(), v.begin(), v.end());
    block.push_back(0);
  }
  if (block.empty())
    block.push_back(0);
  block.push_back(0); // end of the variables
  block.push_back(0x01);
  block.push_back(0x00);
  block.insert(block.end(), programName.begin(), programName.end());
  block.push_back(0);
  const uint16_t paras = static_cast<uint16_t>((block.size() + 15) / 16);
  const uint16_t seg = allocateMemory(paras, 0xFFFF);
  if (seg == 0)
    return 0;
  const uint32_t dst = static_cast<uint32_t>(seg) << 4;
  for (size_t i = 0; i < block.size(); ++i)
    m_memory.write8(dst + static_cast<uint32_t>(i), block[i]);
  return seg;
}

uint16_t DOS::buildChildEnvironment(uint16_t sourceSeg,
                                    const std::string &programName) {
  std::vector<uint8_t> block;
  if (sourceSeg != 0) {
    const uint32_t base = static_cast<uint32_t>(sourceSeg) << 4;
    // Variables run up to the first empty string (a double NUL).
    for (uint32_t i = 0; i < 0x7FFF; ++i) {
      const uint8_t c = m_memory.read8(base + i);
      block.push_back(c);
      if (c == 0 && (i == 0 || block[block.size() - 2] == 0))
        break;
    }
  } else {
    block = {0}; // empty environment: a single NUL
  }
  if (block.empty() || block.back() != 0)
    block.push_back(0);
  block.push_back(0x01); // one string follows: the program name
  block.push_back(0x00);
  for (char c : programName)
    block.push_back(static_cast<uint8_t>(c));
  block.push_back(0);

  const uint16_t paras = static_cast<uint16_t>((block.size() + 15) / 16);
  const uint16_t seg = allocateMemory(paras, 0xFFFF);
  if (seg == 0)
    return 0;
  const uint32_t dst = static_cast<uint32_t>(seg) << 4;
  for (size_t i = 0; i < block.size(); ++i)
    m_memory.write8(dst + static_cast<uint32_t>(i), block[i]);
  return seg;
}

std::string DOS::hostToDosPath(const std::string &hostPath) {
  // Convert a host filesystem path to a DOS-style path relative to the drive
  // root
  fs::path host(hostPath);
  fs::path root(m_hostRootDir);
  std::string result;
  // Try to make the path relative to the drive root
  auto rel = fs::relative(host, root);
  if (!rel.empty() && rel.string().find("..") != 0) {
    result = rel.string();
  } else {
    // Fallback: use just the last components
    result = host.filename().string();
  }
  // Convert separators to backslash and uppercase
  std::transform(result.begin(), result.end(), result.begin(), [](char c) {
    return c == '/'
               ? '\\'
               : static_cast<char>(::toupper(static_cast<unsigned char>(c)));
  });
  return result;
}

namespace {
// Collapse '.' and '..' components against baseRel while clamping at root.
std::string clampRelPath(const std::string &baseRel, const std::string &relPath) {
  std::vector<std::string> parts;
  auto pushFrom = [&parts](const std::string &src) {
    std::string cur;
    auto flush = [&]() {
      if (cur.empty() || cur == ".") {
        cur.clear();
        return;
      }
      if (cur == "..") {
        if (!parts.empty()) {
          parts.pop_back();
        }
      } else {
        parts.push_back(cur);
      }
      cur.clear();
    };
    for (char ch : src) {
      if (ch == '/' || ch == '\\') {
        flush();
      } else {
        cur += ch;
      }
    }
    flush();
  };

  pushFrom(baseRel);
  pushFrom(relPath);

  std::string joined;
  for (size_t i = 0; i < parts.size(); ++i) {
    if (i > 0) {
      joined += '/';
    }
    joined += parts[i];
  }
  return joined;
}
} // namespace

std::string DOS::dosToHostPath(const std::string &dosPath) {
  // Convert a DOS-style path to a host filesystem path
  std::string path = dosPath;

  // Strip drive letter prefix (e.g., "C:\")
  if (path.size() >= 2 && std::isalpha(static_cast<unsigned char>(path[0])) &&
      path[1] == ':') {
    path = path.substr(2);
  }
  // Convert backslashes to forward slashes
  std::transform(path.begin(), path.end(), path.begin(),
                 [](char c) { return c == '\\' ? '/' : c; });
  // If path starts with /, it's absolute from drive root
  if (!path.empty() && path[0] == '/') {
    std::string clamped = clampRelPath("", path.substr(1));
    return DriveManager::matchHostCase(m_hostRootDir, clamped);
  }
  // Relative path — collapse relative to current dir, clamped at m_hostRootDir
  std::error_code ec;
  fs::path relBase = fs::relative(m_currentDir, m_hostRootDir, ec);
  std::string baseRel = (ec || relBase == ".") ? std::string() : relBase.generic_string();
  std::string clamped = clampRelPath(baseRel, path);
  return DriveManager::matchHostCase(m_hostRootDir, clamped);
}

std::string DOS::resolvePath(const std::string &path) {
  if (m_driveManager) {
    std::string resolved = m_driveManager->resolvePath(path);
    if (!resolved.empty()) {
      return resolved;
    }
  }

  std::string resolvedStr;
  // Check for DOS drive letter prefix (e.g. "C:\foo")
  if (path.size() >= 2 && std::isalpha(static_cast<unsigned char>(path[0])) &&
      path[1] == ':') {
    resolvedStr = dosToHostPath(path);
  }
  // Check for DOS backslash or forward slash paths
  else if (!path.empty() && (path[0] == '\\' || path[0] == '/')) {
    resolvedStr = dosToHostPath(path);
  }
  else {
    // If path is already an absolute host path, use as-is
    fs::path p(path);
    if (p.is_absolute()) {
      resolvedStr = path;
    } else {
      // Resolve relative to current dir (case-insensitively, clamped at root)
      resolvedStr = dosToHostPath(path);
    }
  }

  // Security check: ensure the resolved path stays within m_hostRootDir
  fs::path resolvedPath = fs::weakly_canonical(fs::absolute(resolvedStr));
  fs::path rootPath = fs::weakly_canonical(fs::absolute(m_hostRootDir));

  auto [rootEnd, nothing] = std::mismatch(rootPath.begin(), rootPath.end(), resolvedPath.begin(), resolvedPath.end());
  if (rootEnd != rootPath.end()) {
      LOG_WARN("DOS: Path traversal attempt blocked: ", path);
      // An empty result makes every caller fail with "file/path not found"
      // instead of silently operating on the drive root.
      return {};
  }

  return resolvedPath.string();
}

void DOS::writeCharToVRAM(uint8_t c) {
  // As the CON driver does through INT 29h / INT 10h AH=0Eh (BL = 07h):
  // the active page in text modes, glyphs in graphics modes.
  if (m_consoleTap)
    m_consoleTap(c);
  VideoText text(m_memory);
  text.teletype(text.activePage(), c, 0x07, false);
}

DOS::MCB DOS::readMCB(uint16_t segment) {
  uint32_t addr = (segment << 4);
  MCB mcb;
  mcb.type = m_memory.read8(addr + 0);
  mcb.owner = m_memory.read16(addr + 1);
  mcb.size = m_memory.read16(addr + 3);
  for (int i = 0; i < 8; ++i)
    mcb.name[i] = (char)m_memory.read8(addr + 8 + i);
  return mcb;
}

void DOS::writeMCB(uint16_t segment, const MCB &mcb) {
  uint32_t addr = (segment << 4);
  m_memory.write8(addr + 0, mcb.type);
  m_memory.write16(addr + 1, mcb.owner);
  m_memory.write16(addr + 3, mcb.size);
  for (int i = 0; i < 8; ++i)
    m_memory.write8(addr + 8 + i, (uint8_t)mcb.name[i]);
}

bool DOS::freeMemory(uint16_t segment) {
  if (segment == 0) return false;
  uint16_t mcbSeg = segment - 1;
  MCB mcb = readMCB(mcbSeg);
  if ((mcb.type == 'M' || mcb.type == 'Z') && mcb.owner != 0) {
    mcb.owner = 0;
    writeMCB(mcbSeg, mcb);

    // Simplified merge: only merge with next if free
    if (mcb.type == 'M') {
      uint16_t nextSeg = mcbSeg + mcb.size + 1;
      MCB next = readMCB(nextSeg);
      if (next.owner == 0) {
        mcb.type = next.type;
        mcb.size = static_cast<uint16_t>(mcb.size + next.size + 1);
        writeMCB(mcbSeg, mcb);
      }
    }
    LOG_DEBUG("DOS: Freed segment ", std::hex, segment);
    return true;
  } else {
    LOG_ERROR("DOS: Failed to free invalid segment ", std::hex, segment);
    return false;
  }
}

void DOS::handleMemoryManagement() {
  uint8_t ah = m_cpu.getReg8(cpu::AH);
  if (ah == 0x48) { // Allocate
    uint16_t requested = m_cpu.getReg16(cpu::BX);
    uint16_t segment = allocateMemory(requested);
    if (segment != 0) {
      m_cpu.setReg16(cpu::AX, segment);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    } else {
      const uint16_t largestFree = largestFreeBlock();
      m_cpu.setReg16(cpu::AX, 0x0008);      // Insufficient memory
      m_cpu.setReg16(cpu::BX, largestFree); // Largest available block
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x0008, 0x01, 0x04, 0x05);
    }
  } else if (ah == 0x49) { // Free
    uint16_t segment = m_cpu.getSegReg(cpu::ES);
    if (freeMemory(segment)) {
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    } else {
      m_cpu.setReg16(cpu::AX, 0x09); // Memory block address invalid
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x0009, 0x04, 0x05, 0x05);
    }
  } else if (ah == 0x4A) { // Resize
    uint16_t segment = m_cpu.getSegReg(cpu::ES);
    uint16_t requested = m_cpu.getReg16(cpu::BX);
    uint16_t mcbSeg = segment - 1;
    MCB mcb = readMCB(mcbSeg);

    // PSP:0002h (top of memory) is set once at EXEC time; like MS-DOS,
    // SETBLOCK leaves it alone.  DOS/32A reads it after shrinking its block
    // to size the conventional memory it can still allocate.
    auto coalesceFollowingFreeBlocks = [&](MCB &block) {
      while (block.type == 'M') {
        const uint32_t nextSeg32 =
            static_cast<uint32_t>(mcbSeg) + block.size + 1u;
        if (nextSeg32 > LAST_PARA) {
          break;
        }

        const uint16_t nextSeg = static_cast<uint16_t>(nextSeg32);
        const MCB next = readMCB(nextSeg);
        if (next.owner != 0) {
          break;
        }

        block.type = next.type;
        block.size = static_cast<uint16_t>(block.size + 1u + next.size);
      }
    };

    if (mcb.size >= requested) { // Shrink
      if (mcb.size > requested + 1) {
        // Compute the size of the new free block
        uint16_t freeSize = mcb.size - requested - 1;
        uint8_t  freeType = mcb.type; // inherit 'M' or 'Z'

        // Merge with the following block if it is also free
        uint16_t newFreeSeg = static_cast<uint16_t>(mcbSeg + requested + 1);
        if (freeType == 'M') {
          uint16_t afterSeg = static_cast<uint16_t>(newFreeSeg + freeSize + 1);
          if (afterSeg <= LAST_PARA) {
            MCB afterMcb = readMCB(afterSeg);
            if (afterMcb.owner == 0) {
              // Merge: absorb the next free block
              freeSize = static_cast<uint16_t>(freeSize + 1 + afterMcb.size);
              freeType = afterMcb.type; // inherit 'Z' if it was last
            }
          }
        }

        MCB next;
        next.type = freeType;
        next.owner = 0;
        next.size = freeSize;

        mcb.type = 'M';
        mcb.size = requested;

        writeMCB(mcbSeg, mcb);
        writeMCB(newFreeSeg, next);
      }
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DEBUG("DOS: Shrunk segment ", std::hex, segment, " to ", requested,
                " paras");
    } else {
      MCB expanded = mcb;
      coalesceFollowingFreeBlocks(expanded);

      if (expanded.size >= requested) {
        const uint16_t allocSize = requested;
        if (expanded.size > allocSize + 1) {
          MCB newNext;
          newNext.type = expanded.type;
          newNext.owner = 0;
          newNext.size = static_cast<uint16_t>(expanded.size - allocSize - 1);

          expanded.type = 'M';
          expanded.size = allocSize;
          writeMCB(mcbSeg, expanded);
          writeMCB(static_cast<uint16_t>(mcbSeg + allocSize + 1), newNext);
        } else {
          writeMCB(mcbSeg, expanded);
        }
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
        LOG_DEBUG("DOS: Expanded segment ", std::hex, segment, " to ",
                  allocSize, " paras");
        return;
      }

      if (expanded.size != mcb.size || expanded.type != mcb.type) {
        writeMCB(mcbSeg, expanded);
      }

      // Like DOS, never move the block: callers (DOS extenders keeping
      // tables in it, for example) handle the failure themselves using the
      // largest size returned in BX.
      m_cpu.setReg16(cpu::AX, 0x08); // Insufficient memory
      uint16_t maxPossible = expanded.size;
      m_cpu.setReg16(cpu::BX, maxPossible);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x0008, 0x01, 0x04, 0x05);
      LOG_WARN("DOS: Failed to expand segment ", std::hex, segment, " to ",
               requested, " paras (max: 0x", maxPossible, ")");
      dumpMCBChain();
    }
  } else if (ah == 0x58) { // Get/Set Allocation Strategy
    uint8_t al = m_cpu.getReg8(cpu::AL);
    if (al == 0x00) { // Get strategy
      m_cpu.setReg16(cpu::AX, m_allocationStrategy);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DEBUG("DOS: Get Allocation Strategy -> ", m_allocationStrategy);
    } else if (al == 0x01) { // Set strategy
      m_allocationStrategy = m_cpu.getReg16(cpu::BX);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DEBUG("DOS: Set Allocation Strategy to ", m_allocationStrategy);
    } else if (al == 0x02) { // Get UMB link state
      m_cpu.setReg8(cpu::AL, m_umbLinked ? 1 : 0);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DEBUG("DOS: Get UMB Link State -> ", (int)m_umbLinked);
    } else if (al == 0x03) { // Set UMB link state
      m_umbLinked = (m_cpu.getReg8(cpu::BX) != 0);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DEBUG("DOS: Set UMB Link State to ", (int)m_umbLinked);
    } else {
      m_cpu.setReg16(cpu::AX, 0x0001); // Invalid function
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x0001, 0x07, 0x04, 0x01);
      LOG_WARN("DOS: Unknown AH=58h AL=", std::hex, (int)al);
    }
  }
}

void DOS::handleDirectoryService() {
  uint8_t ah = m_cpu.getReg8(cpu::AH);
  uint16_t dx = m_cpu.getReg16(cpu::DX);
  uint32_t addr = m_cpu.getSegBase(cpu::DS) + dx;

  try {
    if (ah == 0x39) { // MKDIR
      std::string rawPath = readFilename(addr);
      if (m_driveManager && m_driveManager->resolveCdromPath(rawPath)) {
        m_cpu.setReg16(cpu::AX, 0x05); // Access denied
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        setExtendedError(0x05, 0x07, 0x04, 0x02);
        return;
      }
      std::string path = resolvePath(rawPath);
      LOG_DEBUG("DOS: MKDIR '", path, "'");
      if (fs::create_directory(path)) {
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
        m_cpu.setReg16(cpu::AX, 0);
      } else {
        m_cpu.setReg16(cpu::AX, 0x03); // Path not found or already exists
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        setExtendedError(0x03, 0x08, 0x03, 0x02);
      }
    } else if (ah == 0x3A) { // RMDIR
      std::string rawPath = readFilename(addr);
      if (m_driveManager && m_driveManager->resolveCdromPath(rawPath)) {
        m_cpu.setReg16(cpu::AX, 0x05); // Access denied
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        setExtendedError(0x05, 0x07, 0x04, 0x02);
        return;
      }
      std::string path = resolvePath(rawPath);
      LOG_DEBUG("DOS: RMDIR '", path, "'");
      if (fs::remove(path)) {
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
        m_cpu.setReg16(cpu::AX, 0);
      } else {
        m_cpu.setReg16(cpu::AX,
                       0x05); // Access denied (or not empty/doesn't exist)
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        setExtendedError(0x05, 0x03, 0x04, 0x02);
      }
    } else if (ah == 0x3B) { // CHDIR
      std::string rawPath = readFilename(addr);
      uint8_t cdDriveIdx = 0;
      if (m_driveManager) {
        if (auto cdRel = m_driveManager->resolveCdromPath(rawPath, &cdDriveIdx)) {
          char driveLetter = static_cast<char>('A' + cdDriveIdx);
          if (m_driveManager->setCurrentDir(driveLetter, *cdRel)) {
            m_dosCurrentDir = m_driveManager->getCurrentDir(cdDriveIdx);
            m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
            m_cpu.setReg16(cpu::AX, 0);
          } else {
            m_cpu.setReg16(cpu::AX, 0x03); // Path not found
            m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
            setExtendedError(0x03, 0x08, 0x03, 0x02);
          }
          return;
        }
      }
      std::string path = resolvePath(rawPath);
      LOG_DEBUG("DOS: CHDIR raw='", rawPath, "' resolved='", path, "'");
      if (fs::exists(path) && fs::is_directory(path)) {
        m_currentDir = path;
        // Update DOS-style current directory
        m_dosCurrentDir = hostToDosPath(path);
        // Update DriveManager if available
        if (m_driveManager) {
          // Detect drive letter from the raw path
          char driveLetter = 0;
          if (rawPath.size() >= 2 && std::isalpha(static_cast<unsigned char>(rawPath[0])) && rawPath[1] == ':') {
            driveLetter = static_cast<char>(std::toupper(static_cast<unsigned char>(rawPath[0])));
          } else {
            driveLetter = m_driveManager->getCurrentDriveLetter();
          }
          m_driveManager->setCurrentDir(driveLetter, m_dosCurrentDir);
        }
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
        m_cpu.setReg16(cpu::AX, 0);
      } else {
        m_cpu.setReg16(cpu::AX, 0x03); // Path not found
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        setExtendedError(0x03, 0x08, 0x03, 0x02);
      }
    } else if (ah == 0x47) { // GETCWD
      uint16_t si = m_cpu.getReg16(cpu::SI);
      uint8_t dl = m_cpu.getReg8(cpu::DL);
      uint32_t outAddr = m_cpu.getSegBase(cpu::DS) + si;

      // DOS returns path relative to drive root (no leading backslash, no drive
      // letter)
      std::string path;
      if (m_driveManager) {
        uint8_t driveIdx = dl == 0 ? m_driveManager->getCurrentDriveIndex() : (dl - 1);
        path = m_driveManager->getCurrentDir(driveIdx);
        // Also sync local state for backward compat
        m_dosCurrentDir = path;
      } else {
        path = m_dosCurrentDir;
      }

      LOG_DEBUG("DOS: GETCWD returning '", path, "'");
      for (size_t i = 0; i < path.length(); ++i) {
        m_memory.write8(outAddr + i, static_cast<uint8_t>(path[i]));
      }
      m_memory.write8(outAddr + path.length(), 0); // Null terminator

      m_cpu.setReg16(cpu::AX, 0x0100);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    }
  } catch (const std::exception &e) {
    LOG_ERROR("DOS Directory Error: ", e.what());
    m_cpu.setReg16(cpu::AX, 0x05); // General failure
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
  }
}

void DOS::handleDriveService() {
  uint8_t ah = m_cpu.getReg8(cpu::AH);
  if (ah == 0x0E) { // Select Default Drive
    uint8_t drive = m_cpu.getReg8(cpu::DL);
    m_currentDrive = drive;
    if (m_driveManager)
      m_driveManager->setCurrentDrive(drive);
    LOG_DEBUG("DOS: Selected drive ", (int)m_currentDrive);
    m_cpu.setReg8(cpu::AL,
                  m_driveManager ? static_cast<uint8_t>(m_driveManager->getMountedCount())
                                 : 5); // fallback: A-E
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
  } else if (ah == 0x19) { // Get Current Default Drive
    m_cpu.setReg8(cpu::AL, m_driveManager ? m_driveManager->getCurrentDriveIndex()
                                          : m_currentDrive);
    LOG_DEBUG("DOS: Current drive is ", (int)(m_driveManager ? m_driveManager->getCurrentDriveIndex() : m_currentDrive));
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
  } else if (ah == 0x1B || ah == 0x1C) { // Get Allocation Info for Default / Specific Drive
    uint8_t drive = 0;
    if (ah == 0x1B) {
      drive = m_driveManager ? m_driveManager->getCurrentDriveIndex() : m_currentDrive;
    } else {
      uint8_t dl = m_cpu.getReg8(cpu::DL);
      drive = (dl == 0) ? (m_driveManager ? m_driveManager->getCurrentDriveIndex() : m_currentDrive)
                        : (dl - 1);
    }
    if (drive > 25) {
      m_cpu.setReg8(cpu::AL, 0xFF); // Invalid drive
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
    } else {
      uint32_t mediaDescPhys = (static_cast<uint32_t>(kListOfListsSeg) << 4) + 0x01E0;
      uint8_t mediaDesc = (drive < 2) ? 0xF0 : 0xF8;
      m_memory.write8(mediaDescPhys, mediaDesc);

      m_cpu.setSegReg(cpu::DS, kListOfListsSeg);
      m_cpu.setReg16(cpu::BX, 0x01E0);
      m_cpu.setReg8(cpu::AL, 32);     // Sectors per cluster
      m_cpu.setReg16(cpu::CX, 512);   // Bytes per sector
      m_cpu.setReg16(cpu::DX, 65535); // Total clusters
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DEBUG("DOS: Get Allocation Info drive ", (int)drive);
    }
  } else if (ah == 0x1F || ah == 0x32) { // Get DPB for Default / Specific Drive
    uint8_t drive = 0;
    if (ah == 0x1F) {
      drive = m_driveManager ? m_driveManager->getCurrentDriveIndex() : m_currentDrive;
    } else {
      uint8_t dl = m_cpu.getReg8(cpu::DL);
      drive = (dl == 0) ? (m_driveManager ? m_driveManager->getCurrentDriveIndex() : m_currentDrive)
                        : (dl - 1);
    }
    if (drive > 25) {
      m_cpu.setReg8(cpu::AL, 0xFF); // Invalid drive
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
    } else {
      uint32_t dpbPhys = (static_cast<uint32_t>(kListOfListsSeg) << 4) + 0x0200;
      m_memory.write8(dpbPhys + 0x00, drive);              // Drive number (0=A, 1=B, 2=C)
      m_memory.write8(dpbPhys + 0x01, 0x00);               // Unit number within driver
      m_memory.write16(dpbPhys + 0x02, 512);               // Bytes per sector
      m_memory.write8(dpbPhys + 0x04, 31);                 // Highest sector in cluster (32 - 1)
      m_memory.write8(dpbPhys + 0x05, 5);                  // Cluster shift (2^5 = 32)
      m_memory.write16(dpbPhys + 0x06, 1);                 // Starting sector of first FAT
      m_memory.write8(dpbPhys + 0x08, 2);                  // Number of FATs
      m_memory.write16(dpbPhys + 0x09, 512);               // Number of root directory entries
      m_memory.write16(dpbPhys + 0x0B, 33);                // First data sector
      m_memory.write16(dpbPhys + 0x0D, 65535);             // Highest cluster number
      m_memory.write8(dpbPhys + 0x0F, 32);                 // Sectors per FAT
      m_memory.write16(dpbPhys + 0x11, 32);                // Root directory sector
      m_memory.write32(dpbPhys + 0x13, farPtr(kListOfListsSeg, kDos5NulHeaderOff)); // Driver header
      m_memory.write8(dpbPhys + 0x17, (drive < 2) ? 0xF0 : 0xF8); // Media descriptor
      m_memory.write8(dpbPhys + 0x18, 0x00);               // Accessed flag
      m_memory.write32(dpbPhys + 0x19, 0xFFFFFFFF);        // Pointer to next DPB

      m_cpu.setSegReg(cpu::DS, kListOfListsSeg);
      m_cpu.setReg16(cpu::BX, 0x0200);
      m_cpu.setReg8(cpu::AL, 0x00); // Success
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DEBUG("DOS: Get DPB drive ", (int)drive);
    }
  } else if (ah == 0x36) { // Get Free Disk Space
    uint8_t drive = m_cpu.getReg8(cpu::DL);
    if (drive == 0)
      drive = (m_driveManager ? m_driveManager->getCurrentDriveIndex() : m_currentDrive) + 1;

    LOG_DEBUG("DOS: Get Free Disk Space for drive ", (int)drive);

    if (m_driveManager) {
      if (auto iso = m_driveManager->getCdromImage(static_cast<uint8_t>(drive - 1))) {
        const uint32_t total = std::min<uint32_t>(iso->volumeSectors(), 65535);
        m_cpu.setReg16(cpu::AX, 1);                             // Sectors per cluster
        m_cpu.setReg16(cpu::BX, 0);                             // Free clusters
        m_cpu.setReg16(cpu::CX, cdrom::IsoImage::kSectorSize);  // Bytes per sector (2048)
        m_cpu.setReg16(cpu::DX, static_cast<uint16_t>(total));  // Total clusters
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
        return;
      }
      char letter = static_cast<char>('A' + drive - 1);
      std::string hostPath = m_driveManager->getHostPath(letter);
      if (!hostPath.empty()) {
        std::error_code ec;
        auto space = fs::space(hostPath, ec);
        if (!ec) {
          constexpr uint32_t bytesPerSector = 512;
          uint64_t totalBytes = space.capacity;
          uint64_t freeBytes = space.available;
          // Use 16KB clusters (32 sectors per cluster) as a reasonable default
          constexpr uint32_t bytesPerCluster = bytesPerSector * 32;
          uint64_t totalClusters64 = totalBytes / bytesPerCluster;
          uint64_t freeClusters64 = freeBytes / bytesPerCluster;
          // DOS 16-bit limits: max 65535 clusters
          uint16_t totalClusters = totalClusters64 > 65535 ? 65535 : static_cast<uint16_t>(totalClusters64);
          uint16_t freeClusters = freeClusters64 > 65535 ? 65535 : static_cast<uint16_t>(freeClusters64);
          m_cpu.setReg16(cpu::AX, 32);           // Sectors per cluster
          m_cpu.setReg16(cpu::BX, freeClusters); // Free clusters
          m_cpu.setReg16(cpu::CX, bytesPerSector); // Bytes per sector
          m_cpu.setReg16(cpu::DX, totalClusters);  // Total clusters
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
          return;
        }
      }
    }

    // Fallback: Mock 1GB total, 500MB free
    m_cpu.setReg16(cpu::AX, 32);    // 32 sectors/cluster (16KB clusters)
    m_cpu.setReg16(cpu::BX, 32768); // 32768 free clusters (512MB)
    m_cpu.setReg16(cpu::CX, 512);   // 512 bytes/sector
    m_cpu.setReg16(cpu::DX, 65535); // 65535 total clusters (~1GB)
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
  }
}

// Case-insensitive DOS wildcard match: '?' matches any single char, '*' matches
// any sequence
static bool globMatchNoCase(const std::string &pattern,
                             const std::string &name) {
  size_t pi = 0, ni = 0;
  size_t starP = std::string::npos, starN = 0;
  while (ni < name.size()) {
    if (pi < pattern.size() &&
        (pattern[pi] == '?' ||
         std::tolower(static_cast<unsigned char>(pattern[pi])) ==
             std::tolower(static_cast<unsigned char>(name[ni])))) {
      ++pi;
      ++ni;
    } else if (pi < pattern.size() && pattern[pi] == '*') {
      starP = pi++;
      starN = ni;
    } else if (starP != std::string::npos) {
      pi = starP + 1;
      ni = ++starN;
    } else {
      return false;
    }
  }
  while (pi < pattern.size() && pattern[pi] == '*')
    ++pi;
  return pi == pattern.size();
}

// DOS wildcard semantics: the base name and the extension are matched
// separately (like the FCB '????????.???' form), so "*.*" also matches
// names without an extension and "*" matches only extension-less names.
static bool dosWildcardMatch(const std::string &pattern,
                             const std::string &name) {
  auto split = [](const std::string &s) {
    size_t dot = s.rfind('.');
    if (dot == std::string::npos)
      return std::pair<std::string, std::string>(s, std::string());
    return std::pair<std::string, std::string>(s.substr(0, dot),
                                               s.substr(dot + 1));
  };
  auto [patBase, patExt] = split(pattern);
  auto [nameBase, nameExt] = split(name);
  return globMatchNoCase(patBase, nameBase) && globMatchNoCase(patExt, nameExt);
}

void DOS::handleDirectorySearch() {
  uint8_t ah = m_cpu.getReg8(cpu::AH);
  // DTA pointer is stored as a segmented address. In PM, its interpretation
  // is tricky. For now, we assume it's a RM pointer or a legacy PM pointer.
  uint16_t dtaSeg = static_cast<uint16_t>(m_dtaPtr >> 16);
  uint16_t dtaOff = static_cast<uint16_t>(m_dtaPtr & 0xFFFF);
  // If in PM, we might need more complex logic, but usually DTA is RM-segment
  // compatible in early DOS/4GW.
  uint32_t dtaAddr = (static_cast<uint32_t>(dtaSeg) << 4) + dtaOff;

  auto fillDTA = [&](const SearchResult &sr) {
    m_memory.write8(dtaAddr + 0x15, sr.dosAttr);
    m_memory.write16(dtaAddr + 0x16, sr.dosTime);
    m_memory.write16(dtaAddr + 0x18, sr.dosDate);
    m_memory.write32(dtaAddr + 0x1A, sr.fileSize);

    // Bytes 0x1E-0x2A: filename (null-terminated, uppercase 8.3)
    std::string upper = sr.name;
    for (auto &ch : upper)
      ch = static_cast<char>(std::toupper(static_cast<unsigned char>(ch)));
    for (int i = 0; i < 13; ++i) {
      uint8_t c = (static_cast<size_t>(i) < upper.size())
                      ? static_cast<uint8_t>(upper[i])
                      : 0;
      m_memory.write8(dtaAddr + 0x1E + i, c);
    }
  };

  auto makeHostSearchResult = [](const fs::path &fullPath, const std::string &dosName) {
    SearchResult sr;
    sr.name = dosName;
    std::error_code ec;
    sr.dosAttr = 0x20; // Archive
    if (fs::is_directory(fullPath, ec))
      sr.dosAttr = 0x10;
    auto perms = fs::status(fullPath, ec).permissions();
    if ((perms & fs::perms::owner_write) == fs::perms::none)
      sr.dosAttr |= 0x01;
    sr.dosTime = (12 << 11) | (0 << 5) | 0;           // 12:00:00
    sr.dosDate = ((2026 - 1980) << 9) | (3 << 5) | 2; // 2026-03-02
    if (fs::is_regular_file(fullPath, ec))
      sr.fileSize = static_cast<uint32_t>(fs::file_size(fullPath, ec));
    return sr;
  };

  if (ah == 0x4E) { // Find First
    uint16_t dx = m_cpu.getReg16(cpu::DX);
    uint32_t nameAddr = m_cpu.getSegBase(cpu::DS) + dx;
    std::string rawPattern = readFilename(nameAddr);
    uint8_t attr = m_cpu.getReg8(cpu::CL);

    uint8_t cdDriveIdx = 0;
    if (m_driveManager) {
      if (auto cdRel = m_driveManager->resolveCdromPath(rawPattern, &cdDriveIdx)) {
        auto iso = m_driveManager->getCdromImage(cdDriveIdx);
        m_searchResults.clear();
        m_searchIndex = 0;

        std::string searchDir;
        std::string filePattern;
        auto directEntry = iso ? iso->lookup(*cdRel) : std::nullopt;
        if (directEntry && directEntry->isDirectory()) {
          searchDir = *cdRel;
          filePattern = "*.*";
        } else {
          auto sep = cdRel->find_last_of('\\');
          if (sep == std::string::npos) {
            searchDir.clear();
            filePattern = *cdRel;
          } else {
            searchDir = cdRel->substr(0, sep);
            filePattern = cdRel->substr(sep + 1);
          }
        }
        m_searchPattern = filePattern;
        m_searchDir = searchDir;

        auto entries = iso ? iso->listDirectory(searchDir) : std::nullopt;
        if (!entries) {
          m_cpu.setReg16(cpu::AX, 0x03); // Path not found
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
          return;
        }
        for (const auto &entry : *entries) {
          if (entry.isDirectory() && !(attr & 0x10))
            continue;
          if (entry.isHidden() && !(attr & 0x02))
            continue;
          if (dosWildcardMatch(filePattern, entry.name)) {
            SearchResult sr;
            sr.name = entry.name;
            sr.dosAttr = entry.dosAttributes();
            sr.dosTime = entry.dosTime();
            sr.dosDate = entry.dosDate();
            sr.fileSize = entry.isDirectory() ? 0 : entry.size;
            m_searchResults.push_back(std::move(sr));
          }
        }
        if (m_searchResults.empty()) {
          m_cpu.setReg16(cpu::AX, 0x12); // No more files
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
          return;
        }
        m_memory.write16(dtaAddr + 0x00, 0);
        fillDTA(m_searchResults[0]);
        m_cpu.setReg16(cpu::AX, 0);
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
        return;
      }
    }

    // Separate directory and filename pattern
    std::string resolvedStr = resolvePath(rawPattern);
    if (resolvedStr.empty()) {
      m_cpu.setReg16(cpu::AX, 0x03); // Path not found
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      return;
    }
    fs::path resolved = fs::path(resolvedStr);
    std::string searchDir;
    std::string filePattern;
    if (fs::is_directory(resolved)) {
      searchDir = resolved.string();
      filePattern = "*.*";
    } else {
      searchDir = resolved.parent_path().string();
      filePattern = resolved.filename().string();
    }
    if (searchDir.empty())
      searchDir = m_currentDir;

    LOG_DEBUG("DOS: FindFirst raw='", rawPattern, "' dir='", searchDir,
              "' pattern='", filePattern, "' attr 0x", std::hex, (int)attr);

    // Collect matching files
    m_searchResults.clear();
    m_searchIndex = 0;
    m_searchPattern = filePattern;
    m_searchDir = searchDir;

    try {
      for (const auto &entry : fs::directory_iterator(searchDir)) {
        std::string fname = entry.path().filename().string();
        // Skip . and ..
        if (fname == "." || fname == "..")
          continue;
        // Attribute filtering: skip dirs unless attr includes 0x10
        if (fs::is_directory(entry.path()) && !(attr & 0x10))
          continue;

        if (dosWildcardMatch(filePattern, fname)) {
          m_searchResults.push_back(makeHostSearchResult(entry.path(), fname));
        }
      }
    } catch (...) {
      m_cpu.setReg16(cpu::AX, 0x03); // Path not found
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      return;
    }

    if (m_searchResults.empty()) {
      m_cpu.setReg16(cpu::AX, 0x12); // No more files
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      LOG_DEBUG("DOS: FindFirst no matches for '", filePattern, "' in '",
                searchDir, "'");
      return;
    }

    // Store search state in DTA reserved area
    m_memory.write16(dtaAddr + 0x00, 0); // match index = 0

    fillDTA(m_searchResults[0]);
    LOG_DOS("DOS: FindFirst matched '", m_searchResults[0].name,
            "' (", m_searchResults.size(), " total)");

    m_cpu.setReg16(cpu::AX, 0);
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);

  } else if (ah == 0x4F) { // Find Next
    uint16_t index = m_memory.read16(dtaAddr + 0x00);
    index++;

    if (index >= m_searchResults.size()) {
      m_cpu.setReg16(cpu::AX, 0x12); // No more files
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      LOG_DEBUG("DOS: FindNext end of results");
      return;
    }

    m_memory.write16(dtaAddr + 0x00, index);

    fillDTA(m_searchResults[index]);
    LOG_DOS("DOS: FindNext matched '", m_searchResults[index].name, "'");

    m_cpu.setReg16(cpu::AX, 0);
    m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
  }
}

uint16_t DOS::allocateMemory(uint16_t requested, uint16_t owner) {
  uint16_t current = FIRST_MCB_SEGMENT;
  uint16_t chosenBlock = 0;
  uint16_t bestFitSize = 0xFFFF;
  int mcbCount = 0;
  uint8_t strategy = static_cast<uint8_t>(m_allocationStrategy & 0x03);

  while (true) {
    if (mcbCount++ > 1000) {
      LOG_ERROR("DOS: MCB chain corrupted or too long (infinite loop?) at 0x",
                std::hex, current);
      dumpMCBChain();
      return 0;
    }
    MCB mcb = readMCB(current);
    // Like DOS, merge a free block with the free blocks that follow it
    // before judging its size.
    if (mcb.owner == 0 && mcb.type == 'M') {
      bool merged = false;
      while (mcb.type == 'M') {
        const uint32_t nextSeg = static_cast<uint32_t>(current) + mcb.size + 1;
        if (nextSeg >= LAST_PARA)
          break;
        const MCB next = readMCB(static_cast<uint16_t>(nextSeg));
        if (next.owner != 0 || (next.type != 'M' && next.type != 'Z'))
          break;
        mcb.type = next.type;
        mcb.size = static_cast<uint16_t>(mcb.size + 1 + next.size);
        merged = true;
      }
      if (merged)
        writeMCB(current, mcb);
    }
    if (mcb.owner == 0 && mcb.size >= requested) {
      if (strategy == 0x00) { // First fit
        chosenBlock = current;
        break;
      } else if (strategy == 0x01) { // Best fit
        if (mcb.size < bestFitSize) {
          chosenBlock = current;
          bestFitSize = mcb.size;
        }
      } else if (strategy == 0x02) { // Last fit
        chosenBlock = current;
      }
    }
    if (mcb.type == 'Z')
      break;
    uint32_t next = (uint32_t)current + mcb.size + 1;
    if (next > 0xFFFF || next > LAST_PARA)
      break;
    current = static_cast<uint16_t>(next);
  }

  if (chosenBlock == 0) {
    // No free block found. The PSP likely owns all conventional memory.
    // Auto-shrink the PSP to make room for this allocation.
    // Real DOS programs shrink via INT 21h/AH=4Ah, but some neglect to.
    uint16_t scan = FIRST_MCB_SEGMENT;
    for (int i = 0; i < 100; ++i) {
      MCB mcb = readMCB(scan);
      // Only the program's own block, and only while it still reaches the
      // top of conventional memory (the last block), is shrunk; a program
      // that sized its block with AH=4Ah gets the normal failure.
      const bool pspBlock = scan == static_cast<uint16_t>(m_pspSegment - 1) &&
                            mcb.owner == m_pspSegment;
      if (pspBlock && mcb.type != 'Z')
        break;
      if (pspBlock) {
        uint16_t pspMcbSeg = scan;
        uint16_t keepParas;

        if (mcb.size > requested + 0x11u) {
          // Enough room to satisfy the request — shrink to requested + margin.
          keepParas = requested + 0x20u;
        } else {
          // Request too large for available memory. Still shrink the PSP
          // so a free block is created — the caller (INT 21h/AH=48h) will
          // return the largest free size to the program.
          // Use PSP offset 0x02 (top-of-memory segment) to estimate the
          // minimum the program needs, but only if it has been updated
          // from the initial "own everything" sentinel (0xA000).
          uint16_t pspTop = m_memory.read16(
              (static_cast<uint32_t>(m_pspSegment) << 4u) + 0x02u);
          uint16_t pspClaimedParas = (pspTop > m_pspSegment)
                                         ? static_cast<uint16_t>(pspTop - m_pspSegment)
                                         : 0u;

          if (pspClaimedParas > 0 && pspClaimedParas < mcb.size) {
            // PSP:0x02 was already shrunk (e.g. by SETBLOCK).  Use that.
            keepParas = pspClaimedParas;
          } else {
            // PSP:0x02 still shows the "own everything" value (0xA000).
            // Shrink the PSP enough to guarantee at least a 1‑paragraph
            // trailing free MCB so the AH=48h error path can return a
            // non‑zero largestFree.  Compute max shrink while leaving
            // room for the free MCB.
            uint16_t maxKeep = static_cast<uint16_t>(LAST_PARA - pspMcbSeg - 2u);
            if (maxKeep < mcb.size && maxKeep >= 0x10u) {
              keepParas = maxKeep;
            } else {
              break; // cannot create a free block — nothing to do
            }
          }
        }
        if (keepParas > mcb.size) keepParas = mcb.size;
        if (keepParas >= mcb.size) break; // Can't shrink — nothing to free

        mcb.type = 'M';
        mcb.size = keepParas;
        writeMCB(pspMcbSeg, mcb);

        // Create free MCB after shrunk PSP
        uint16_t freeMcbSeg = static_cast<uint16_t>(pspMcbSeg + keepParas + 1u);
        if (freeMcbSeg < LAST_PARA) {
          uint32_t freeMcbAddr = static_cast<uint32_t>(freeMcbSeg) << 4u;
          uint16_t freeSize = static_cast<uint16_t>(LAST_PARA - freeMcbSeg);
          m_memory.write8(freeMcbAddr, 'Z');
          m_memory.write16(freeMcbAddr + 1u, 0u);
          m_memory.write16(freeMcbAddr + 3u, freeSize);
          for (int k = 0; k < 8; ++k)
            m_memory.write8(freeMcbAddr + 8u + k, 0u);

          // Update PSP top-of-memory
          uint16_t newTop = static_cast<uint16_t>(m_pspSegment + keepParas);
          if (newTop < 0xA000)
            m_memory.write16((static_cast<uint32_t>(m_pspSegment) << 4u) + 0x02u, newTop);

          LOG_INFO("DOS: Auto-shrunk PSP to 0x", std::hex, keepParas,
                   " paras for allocation; free block at 0x", freeMcbSeg);
        } else {
          // No room for a trailing free MCB — revert PSP type to 'Z'
          // so the chain stays valid.
          m_memory.write8(static_cast<uint32_t>(pspMcbSeg << 4), 'Z');
        }

        // Retry allocation — scan again for the newly created free block
        chosenBlock = 0;
        bestFitSize = 0xFFFF;
        current = FIRST_MCB_SEGMENT;
        for (int retryCount = 0; retryCount < 100; ++retryCount) {
          MCB m2 = readMCB(current);
          if (m2.owner == 0 && m2.size >= requested) {
            if (strategy == 0x00) {
              chosenBlock = current;
              break;
            } else if (strategy == 0x01) {
              if (m2.size < bestFitSize) {
                chosenBlock = current;
                bestFitSize = m2.size;
              }
            } else if (strategy == 0x02) {
              chosenBlock = current;
            }
          }
          if (m2.type == 'Z') break;
          uint32_t nxt = static_cast<uint32_t>(current) + m2.size + 1;
          if (nxt > 0xFFFF || nxt > LAST_PARA) break;
          current = static_cast<uint16_t>(nxt);
        }
        break;
      }
      if (mcb.type == 'Z') break;
      uint32_t nxt = static_cast<uint32_t>(scan) + mcb.size + 1;
      if (nxt > 0xFFFF || nxt > LAST_PARA) break;
      scan = static_cast<uint16_t>(nxt);
    }
  }

  if (chosenBlock != 0) {
    MCB mcb = readMCB(chosenBlock);
    uint16_t actualOwner = owner;
    if (actualOwner == 0xFFFF) {
        actualOwner = (m_pspSegment != 0) ? m_pspSegment : (chosenBlock + 1);
    }

    LOG_INFO("DOS: allocateMemory(", requested, " paras) -> found block at 0x", 
             std::hex, chosenBlock, " (size 0x", mcb.size, "), owner: 0x", actualOwner);

    if (mcb.size > requested + 1) { // Split
      MCB next;
      memset(&next, 0, sizeof(next));
      next.type = mcb.type;
      next.owner = 0;
      next.size = mcb.size - requested - 1;

      mcb.type = 'M';
      mcb.size = requested;
      mcb.owner = actualOwner;

      writeMCB(chosenBlock, mcb);
      uint16_t nextMcbSeg = static_cast<uint16_t>(chosenBlock + requested + 1);
      writeMCB(nextMcbSeg, next);
      LOG_INFO("DOS: Split block at 0x", std::hex, chosenBlock, " -> new free block at 0x", nextMcbSeg, " size 0x", next.size);
      // Verify the split didn't corrupt
      { MCB vfy = readMCB(chosenBlock); LOG_INFO("DOS: verify alloc MCB at 0x", std::hex, chosenBlock, " type=0x", (int)vfy.type, " owner=0x", vfy.owner, " size=0x", vfy.size); }
      { MCB vfy = readMCB(nextMcbSeg); LOG_INFO("DOS: verify free MCB at 0x", std::hex, nextMcbSeg, " type=0x", (int)vfy.type, " owner=0x", vfy.owner, " size=0x", vfy.size); }
    } else {
      mcb.owner = actualOwner;
      writeMCB(chosenBlock, mcb);
    }
    return chosenBlock + 1;
  }
  LOG_DOS("DOS: allocateMemory(", requested, " paras) failed: no free block large enough");
  return 0;
}

uint16_t DOS::largestFreeBlock() {
  uint16_t current = FIRST_MCB_SEGMENT;
  uint32_t largest = 0, run = 0;
  for (int i = 0; i < 4096; ++i) {
    const MCB mcb = readMCB(current);
    if (mcb.type != 'M' && mcb.type != 'Z')
      break;
    if (mcb.owner == 0) {
      // A free block directly after another one merges with it (its MCB
      // paragraph becomes usable too).
      run = run ? run + 1 + mcb.size : mcb.size;
      largest = std::max(largest, run);
    } else {
      run = 0;
    }
    if (mcb.type == 'Z')
      break;
    const uint32_t next = static_cast<uint32_t>(current) + mcb.size + 1;
    if (next >= LAST_PARA)
      break;
    current = static_cast<uint16_t>(next);
  }
  return static_cast<uint16_t>(std::min<uint32_t>(largest, 0xFFFF));
}

void DOS::freeBlocksOwnedBy(uint16_t psp) {
  uint16_t current = FIRST_MCB_SEGMENT;
  for (int i = 0; i < 4096; ++i) {
    MCB mcb = readMCB(current);
    if (mcb.type != 'M' && mcb.type != 'Z')
      break;
    if (mcb.owner == psp) {
      mcb.owner = 0;
      writeMCB(current, mcb);
    }
    if (mcb.type == 'Z')
      break;
    const uint32_t next = static_cast<uint32_t>(current) + mcb.size + 1;
    if (next >= LAST_PARA)
      break;
    current = static_cast<uint16_t>(next);
  }
}

bool DOS::shrinkCurrentPSPBlock(uint16_t paragraphs) {
  const uint16_t mcbSeg = static_cast<uint16_t>(m_pspSegment - 1);
  MCB mcb = readMCB(mcbSeg);
  if ((mcb.type != 'M' && mcb.type != 'Z') || mcb.owner != m_pspSegment)
    return false;
  if (mcb.size <= paragraphs + 1u)
    return true;
  MCB rest;
  rest.type = mcb.type;
  rest.owner = 0;
  rest.size = static_cast<uint16_t>(mcb.size - paragraphs - 1);
  for (auto &c : rest.name)
    c = 0;
  mcb.type = 'M';
  mcb.size = paragraphs;
  writeMCB(mcbSeg, mcb);
  writeMCB(static_cast<uint16_t>(mcbSeg + paragraphs + 1), rest);
  m_memory.write16((static_cast<uint32_t>(m_pspSegment) << 4) + 0x02,
                   static_cast<uint16_t>(m_pspSegment + paragraphs));
  return true;
}

void DOS::dumpMCBChain() {
  uint16_t current = FIRST_MCB_SEGMENT;
  LOG_INFO("--- DOS MCB Chain Dump ---");
  int count = 0;
  while (count++ < 100) {
    MCB mcb = readMCB(current);
    if (mcb.type != 'M' && mcb.type != 'Z') {
      LOG_WARN("DOS: MCB chain corrupted at 0x", std::hex, current, " type=0x", (int)mcb.type);
      break;
    }
    LOG_INFO("MCB [", (char)mcb.type, "] Seg: 0x", std::hex, current,
             " Owner: 0x", mcb.owner, " Size: ", std::dec, mcb.size, " paras");
    if (mcb.type == 'Z')
      break;
    uint32_t next = (uint32_t)current + mcb.size + 1;
    if (next >= LAST_PARA)
      break;
    current = static_cast<uint16_t>(next);
  }
}

void DOS::clearOverlayInfo() {
  m_programPath.clear();
  m_neAlignShift = 0;
  m_neInitialLoadSegment = 0;
  m_neSegments.clear();
  m_fbovOverlays.clear();
}

void DOS::setNEInfo(const std::string &path, uint16_t alignShift,
                    const std::vector<NESegment> &segments,
                    uint16_t initialLoadSegment) {
  m_programPath = path;
  m_neAlignShift = alignShift;
  m_neSegments = segments;
  m_neInitialLoadSegment = initialLoadSegment;

  // Mark the first code segment as loaded if it's already in memory
  // (Actually, ProgramLoader loads the first segment of code to
  // m_neInitialLoadSegment)
  if (!m_neSegments.empty()) {
    m_neSegments[0].loadedSegment = m_neInitialLoadSegment;
  }

  LOG_INFO("DOS: VROOMM Registered ", segments.size(), " segments. Initial: 0x",
           std::hex, initialLoadSegment, " AlignShift: ", alignShift);
}

void DOS::setFBOVInfo(const std::string &path,
                      const std::vector<FBOVOverlay> &overlays) {
  m_programPath = path;
  m_fbovOverlays = overlays;

  LOG_INFO("DOS: FBOV Registered ", overlays.size(), " overlay blocks for ",
           path);
  for (const auto &overlay : m_fbovOverlays) {
    LOG_DOS("DOS: FBOV overlay id=", std::dec, overlay.overlayId,
            " fileOff=0x", std::hex, overlay.fileOffset, " size=0x",
            overlay.fileSize, " auxOff=0x", overlay.auxOffset,
            " auxCount=0x", overlay.auxCount);
  }
}

uint16_t DOS::loadOverlaySegment(uint16_t segIndex) {
  LOG_DEBUG("DOS: loadOverlaySegment(", std::dec, segIndex, ")");
  if (segIndex >= m_neSegments.size()) {
    LOG_ERROR("DOS: loadOverlaySegment out of bounds: ", segIndex);
    return 0;
  }
  if (m_neSegments[segIndex].loadedSegment != 0)
    return m_neSegments[segIndex].loadedSegment;

  auto &seg = m_neSegments[segIndex];
  LOG_DOS("DOS: Loading overlay segment ", std::dec, segIndex + 1, " from ",
          m_programPath);

  std::ifstream file(m_programPath, std::ios::binary);
  if (!file) {
    LOG_ERROR("DOS: Failed to open program file for overlay loading: ",
              m_programPath);
    return 0;
  }

  uint32_t fileOffset = static_cast<uint32_t>(seg.fileOffsetSector)
                        << m_neAlignShift;
  uint32_t sizeInFile = seg.length == 0 ? 0x10000 : seg.length;
  uint32_t memSize = seg.minAlloc == 0 ? 0x10000 : seg.minAlloc;
  if (sizeInFile > memSize)
    memSize = sizeInFile;

  LOG_DOS("DOS: Overlay seg ", std::dec, segIndex + 1, ": sector=0x", std::hex,
          seg.fileOffsetSector, " (fileOff=0x", fileOffset, ") len=0x",
          seg.length, " flags=0x", seg.flags, " minAlloc=0x", seg.minAlloc);

  uint16_t paragraphs = (uint16_t)((memSize + 15) / 16);

  // Allocate memory using AH=48h logic
  m_cpu.setReg8(cpu::AH, 0x48);
  m_cpu.setReg16(cpu::BX, paragraphs);
  handleMemoryManagement();

  if (m_cpu.getEFLAGS() & cpu::FLAG_CARRY) {
    LOG_ERROR("DOS: Failed to allocate memory (", std::dec, paragraphs,
              " paras) for overlay segment ", segIndex + 1);
    return 0;
  }

  uint16_t targetSegment = (uint16_t)m_cpu.getReg16(cpu::AX);
  seg.loadedSegment = targetSegment;

  file.seekg(fileOffset, std::ios::beg);
  std::vector<uint8_t> buffer(paragraphs * 16, 0);
  file.read(reinterpret_cast<char *>(buffer.data()), sizeInFile);

  // Check for relocation information (flag 0x0100)
  if (seg.flags & 0x0100) {
    LOG_DOS("DOS: Segment ", std::dec, segIndex + 1,
            " has relocation information.");
    file.seekg(fileOffset + sizeInFile, std::ios::beg);
    uint16_t numRelocs = 0;
    file.read(reinterpret_cast<char *>(&numRelocs), 2);
    LOG_DOS("DOS: Applying ", std::dec, numRelocs, " fixups...");

    for (int i = 0; i < numRelocs; ++i) {
      uint8_t r[8];
      file.read(reinterpret_cast<char *>(r), 8);

      uint8_t sourceType =
          r[0]; // Standard NE: 0=LoByte, 2=Segment, 3=Far Addr, 5=Offset
      uint8_t flags = r[1];
      uint16_t nextOffset = *reinterpret_cast<uint16_t *>(&r[2]);
      uint16_t targetSegIdx =
          *reinterpret_cast<uint16_t *>(&r[4]); // 1-based index
      uint16_t targetOffset = *reinterpret_cast<uint16_t *>(&r[6]);

      uint8_t relocType = flags & 0x03;
      bool additive = (flags & 0x04) != 0;

      if (relocType == 0) { // Internal Reference
        uint16_t actualTargetSeg = 0;
        LOG_DOS("DOS: Reloc Internal index ", std::dec, targetSegIdx,
                " offset 0x", std::hex, targetOffset, " at relOffset 0x",
                nextOffset);

        if (targetSegIdx > 0 && targetSegIdx <= m_neSegments.size()) {
          actualTargetSeg = m_neSegments[targetSegIdx - 1].loadedSegment;
          if (actualTargetSeg == 0)
            actualTargetSeg = loadOverlaySegment(targetSegIdx - 1);
        } else if (targetSegIdx == 255) {
          actualTargetSeg = m_neSegments[segIndex].loadedSegment;
          LOG_DOS("DOS: Reloc mapping segment 255 -> self (0x", std::hex,
                  actualTargetSeg, ")");
        } else {
          LOG_ERROR("DOS: Reloc Internal Ref invalid segment index ", std::dec,
                    targetSegIdx);
          continue;
        }

        if (actualTargetSeg == 0)
          continue;

        int chainCount = 0;
        while (nextOffset != 0xFFFF) {
          LOG_DEBUG("DOS: Reloc chain site: targetSeg=0x", std::hex,
                    actualTargetSeg, " at relOffset=0x", nextOffset);
          if (chainCount++ > 100) {
            LOG_ERROR(
                "DOS: Relocation chain too long or cyclic at relOffset 0x",
                std::hex, nextOffset);
            break;
          }
          if ((size_t)nextOffset >= buffer.size())
            break;

          uint16_t currentSiteValue = 0;
          if ((size_t)nextOffset + 1 < buffer.size()) {
            currentSiteValue =
                *reinterpret_cast<uint16_t *>(&buffer[nextOffset]);
          }

          // For additive relocations, apply the target offset over the existing
          // inline offset.
          uint16_t finalOffset = targetOffset;
          if (additive) {
            finalOffset += currentSiteValue;
          }

          if (sourceType == 2) { // 16-bit Segment (2 bytes)
            if ((size_t)nextOffset + 1 < buffer.size()) {
              buffer[nextOffset] = actualTargetSeg & 0xFF;
              buffer[nextOffset + 1] = (actualTargetSeg >> 8) & 0xFF;
            }
          } else if (sourceType ==
                     3) { // 32-bit Far Address (16-bit offset + 16-bit segment)
            if ((size_t)nextOffset + 3 < buffer.size()) {
              buffer[nextOffset] = finalOffset & 0xFF;
              buffer[nextOffset + 1] = (finalOffset >> 8) & 0xFF;
              buffer[nextOffset + 2] = actualTargetSeg & 0xFF;
              buffer[nextOffset + 3] = (actualTargetSeg >> 8) & 0xFF;
            }
          } else if (sourceType == 5) { // 16-bit Offset (2 bytes)
            if ((size_t)nextOffset + 1 < buffer.size()) {
              buffer[nextOffset] = finalOffset & 0xFF;
              buffer[nextOffset + 1] = (finalOffset >> 8) & 0xFF;
            }
          } else if (sourceType == 0) { // 8-bit LoByte (1 byte)
            buffer[nextOffset] = finalOffset & 0xFF;
          }

          if (additive)
            break;                       // Additive relocations do not chain
          nextOffset = currentSiteValue; // Move to next item in chain
        }
      } else if (relocType == 1 || relocType == 2) {
        // Imported Ordinal / Name - Not implemented yet
      }
    }
  }

  uint32_t targetAddr = (targetSegment << 4);
  for (uint32_t i = 0; i < buffer.size(); ++i) {
    m_memory.write8(targetAddr + i, buffer[i]);
  }

  LOG_DOS("DOS: Loaded overlay segment ", std::dec, segIndex + 1, " to 0x",
          std::hex, targetSegment);
  return targetSegment;
}

uint16_t DOS::loadFBOVOverlay(size_t overlayIndex) {
  LOG_DEBUG("DOS: loadFBOVOverlay(", std::dec, overlayIndex, ")");
  if (overlayIndex >= m_fbovOverlays.size()) {
    LOG_ERROR("DOS: loadFBOVOverlay out of bounds: ", overlayIndex);
    return 0;
  }

  auto &overlay = m_fbovOverlays[overlayIndex];
  if (overlay.loadedSegment != 0)
    return overlay.loadedSegment;
  if (overlay.fileSize == 0) {
    LOG_ERROR("DOS: FBOV overlay id ", std::dec, overlay.overlayId,
              " has zero size");
    return 0;
  }

  const uint16_t paragraphs =
      static_cast<uint16_t>((overlay.fileSize + 15u) / 16u);

  m_cpu.setReg8(cpu::AH, 0x48);
  m_cpu.setReg16(cpu::BX, paragraphs);
  handleMemoryManagement();

  if (m_cpu.getEFLAGS() & cpu::FLAG_CARRY) {
    LOG_ERROR("DOS: Failed to allocate memory (", std::dec, paragraphs,
              " paras) for FBOV overlay id ", overlay.overlayId);
    return 0;
  }

  const uint16_t targetSegment = static_cast<uint16_t>(m_cpu.getReg16(cpu::AX));
  overlay.loadedSegment = targetSegment;

  std::ifstream file(m_programPath, std::ios::binary);
  if (!file) {
    LOG_ERROR("DOS: Failed to open program file for FBOV loading: ",
              m_programPath);
    overlay.loadedSegment = 0;
    return 0;
  }

  file.seekg(static_cast<std::streamoff>(overlay.fileOffset), std::ios::beg);
  std::vector<uint8_t> buffer(static_cast<size_t>(paragraphs) * 16u, 0);
  file.read(reinterpret_cast<char *>(buffer.data()),
            static_cast<std::streamsize>(overlay.fileSize));
  if (static_cast<uint32_t>(file.gcount()) != overlay.fileSize) {
    LOG_ERROR("DOS: Failed to read FBOV overlay id ", std::dec,
              overlay.overlayId, " size=0x", std::hex, overlay.fileSize,
              " from file offset 0x", overlay.fileOffset);
    overlay.loadedSegment = 0;
    return 0;
  }

  const uint32_t targetAddr = static_cast<uint32_t>(targetSegment) << 4u;
  for (uint32_t i = 0; i < buffer.size(); ++i) {
    m_memory.write8(targetAddr + i, buffer[i]);
  }

  LOG_DOS("DOS: Loaded FBOV overlay id ", std::dec, overlay.overlayId,
          " from 0x", std::hex, overlay.fileOffset, " to 0x",
          targetSegment);
  return targetSegment;
}

void DOS::handleFileService() {
  uint8_t ah = m_cpu.getReg8(cpu::AH);
  if (ah == 0x3C) { // Create or Truncate File
    uint16_t dx = m_cpu.getReg16(cpu::DX);
    uint32_t nameAddr = m_cpu.getSegBase(cpu::DS) + dx;
    std::string filename = readFilename(nameAddr);
    if (m_driveManager && m_driveManager->resolveCdromPath(filename)) {
      m_cpu.setReg16(cpu::AX, 0x05); // Access denied (read-only CD-ROM)
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x05, 0x07, 0x04, 0x02);
      return;
    }
    std::string hostPath = resolvePath(filename);

    auto fh = std::make_shared<FileHandle>();
    fh->path = hostPath;
    fh->stream.open(hostPath, std::ios::out | std::ios::binary |
                                  std::ios::trunc | std::ios::in);

    if (fh->stream.is_open()) {
      stampNow(fh->fileDate, fh->fileTime);
      uint16_t handle = storeHandle(std::move(fh));
      m_cpu.setReg16(cpu::AX, handle); // DOS handles start at 5
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      syncJFT(handle, static_cast<uint8_t>(handle));
      LOG_DOS("DOS: Created file '", hostPath,
              "' handle=", handle);
    } else {
      m_cpu.setReg16(cpu::AX, 0x03); // Path not found
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x03, 0x08, 0x03, 0x02);
      LOG_ERROR("DOS: Failed to create file '", hostPath, "'");
    }
  } else if (ah == 0x3D) { // Open Existing File
    uint16_t dx = m_cpu.getReg16(cpu::DX);
    uint8_t accessMode =
        m_cpu.getReg8(cpu::AL) & 0x03; // 0=Read, 1=Write, 2=Read/Write
    uint32_t nameAddr = m_cpu.getSegBase(cpu::DS) + dx;
    std::string filename = readFilename(nameAddr);
    LOG_DEBUG("DOS: Open file '", filename, "' accessMode=", (int)accessMode);

    if (isEMSDeviceProbe(filename)) {
      auto fh = std::make_shared<FileHandle>();
      fh->path = upperASCII(fs::path(filename).filename().string());
      fh->kind = FileHandle::Kind::EMSDevice;
      uint16_t handle = storeHandle(std::move(fh));
      m_cpu.setReg16(cpu::AX, handle);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      syncJFT(handle, static_cast<uint8_t>(handle));
      LOG_DOS("DOS: Opened EMS device '",
              m_fileHandles.back()->path, "' handle=", handle);
      return;
    }

    uint8_t cdDriveIdx = 0;
    if (m_driveManager) {
      if (auto cdRel = m_driveManager->resolveCdromPath(filename, &cdDriveIdx)) {
        auto iso = m_driveManager->getCdromImage(cdDriveIdx);
        auto entry = iso ? iso->lookup(*cdRel) : std::nullopt;
        if (!entry) {
          m_cpu.setReg16(cpu::AX, 0x02); // File not found
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
          setExtendedError(0x02, 0x08, 0x03, 0x02);
          return;
        }
        if (entry->isDirectory() || accessMode != 0) {
          m_cpu.setReg16(cpu::AX, 0x05); // Access denied
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
          setExtendedError(0x05, 0x07, 0x04, 0x02);
          return;
        }
        auto fh = std::make_shared<FileHandle>();
        fh->path = filename;
        fh->kind = FileHandle::Kind::IsoFile;
        fh->isoImage = std::move(iso);
        fh->isoEntry = *entry;
        fh->isoPos = 0;
        fh->isoDriveIdx = cdDriveIdx;
        fh->fileTime = entry->dosTime();
        fh->fileDate = entry->dosDate();
        uint16_t handle = storeHandle(std::move(fh));
        m_cpu.setReg16(cpu::AX, handle);
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
        syncJFT(handle, static_cast<uint8_t>(handle));
        LOG_DOS("DOS: Opened ISO file '", filename, "' handle=", handle);
        return;
      }
    }

    std::string hostPath = resolvePath(filename);

    // Directories (and unresolvable names) cannot be opened as files.
    // std::ifstream happily "opens" a directory on POSIX hosts.
    {
      std::error_code dirEc;
      if (!hostPath.empty() && fs::is_directory(hostPath, dirEc)) {
        m_cpu.setReg16(cpu::AX, 0x05); // Access denied
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        setExtendedError(0x05, 0x07, 0x04, 0x02);
        return;
      }
    }

    auto fh = std::make_shared<FileHandle>();
    fh->path = hostPath;

    // DOS extenders (e.g., DOS/4GW) may reopen their own EXE by a truncated
    // name (like ".EXE") when they can't find the program name from PM.
    // Fall back to the loaded program's host path if the name looks like
    // just an extension and the file doesn't exist.
    if (!fs::exists(hostPath) && !m_programPath.empty()) {
      // Only a bare extension (e.g. "C:\\.EXE") is treated as the program's
      // own executable; any other missing *.EXE must fail normally, or
      // existence probes (e.g. the Watcom stub looking for DOS4G.EXE)
      // would "find" the running program instead.
      std::string fnStr = filename;
      size_t sep = fnStr.find_last_of("\\/:");
      if (sep != std::string::npos)
        fnStr = fnStr.substr(sep + 1);
      fnStr = upperASCII(fnStr);
      if (fnStr == ".EXE") {
        hostPath = m_programPath;
        fh->path = hostPath;
        LOG_INFO("DOS: Filename fallback: '", filename, "' -> '",
                 hostPath, "'");
      }
    }

    std::ios::openmode mode = std::ios::binary;
    if (accessMode == 0)
      mode |= std::ios::in;
    else if (accessMode == 1)
      // Write-only: DOS opens at offset 0 without truncating.  (ios::app
      // would force every write to the end of the file.)
      mode |= std::ios::in | std::ios::out;
    else
      mode |= std::ios::in | std::ios::out;

    fh->stream.open(hostPath, mode);

    if (fh->stream.is_open()) {
      stampNow(fh->fileDate, fh->fileTime);
      uint16_t handle = storeHandle(std::move(fh));
      m_cpu.setReg16(cpu::AX, handle);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      syncJFT(handle, static_cast<uint8_t>(handle));
      LOG_DOS("DOS: Opened file '", hostPath,
              "' handle=", handle);
    } else {
      m_cpu.setReg16(cpu::AX, 0x02); // File/device not found (EMS absent)
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x02, 0x08, 0x03, 0x02);
      LOG_DOS("DOS: Failed to open file '", hostPath, "'");
    }
  } else if (ah == 0x3E) { // Close File
    uint16_t handle = m_cpu.getReg16(cpu::BX);
    if (handle >= 5 && handle - 5 < m_fileHandles.size() &&
        m_fileHandles[handle - 5]) {
      releaseHandle(m_fileHandles[handle - 5]); // Free slot
      syncJFT(handle, 0xFF);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DOS("DOS: Closed file handle=", handle);
    } else if (handle < 5) { // Standard handles
      // A redirected standard handle lets go of its file and becomes the
      // console again (the emulator keeps 0-4 usable for the next program).
      if (m_stdHandles[handle] && !m_stdHandles[handle]->isConsole()) {
        releaseHandle(m_stdHandles[handle]);
        auto con = std::make_shared<FileHandle>();
        con->kind = FileHandle::Kind::Console;
        con->device = static_cast<uint8_t>(handle);
        m_stdHandles[handle] = std::move(con);
      }
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DOS("DOS: Closed standard handle=", handle);
    } else {
      m_cpu.setReg16(cpu::AX, 0x06); // Invalid handle
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x06, 0x07, 0x04, 0x01);
    }
  } else if (ah == 0x45) { // Duplicate File Handle
    uint16_t handle = m_cpu.getReg16(cpu::BX);
    if (auto *slot = handleSlot(handle)) {
      // A standard handle duplicates to a new handle on the same device,
      // which later restores a redirected one (dup / dup2).
      uint16_t newH = storeHandle(*slot);
      m_cpu.setReg16(cpu::AX, newH);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      syncJFT(newH, static_cast<uint8_t>(handle));
      LOG_DOS("DOS: Duplicated handle=", handle, " -> ", newH);
    } else {
      m_cpu.setReg16(cpu::AX, 0x06); // Invalid handle
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x06, 0x07, 0x04, 0x01);
      LOG_DOS("DOS: Duplicate handle failed for invalid handle=", handle);
    }
  } else if (ah == 0x46) { // Force Duplicate / Redirect Handle
    // BX = source handle, CX = target handle
    // Makes target handle refer to the same file/device as source.
    // If target was open, it is closed first.
    uint16_t srcHandle = m_cpu.getReg16(cpu::BX);
    uint16_t dstHandle = m_cpu.getReg16(cpu::CX);

    auto *srcSlot = handleSlot(srcHandle);
    if (srcSlot && srcHandle != dstHandle) {
      std::shared_ptr<FileHandle> src = *srcSlot;
      std::shared_ptr<FileHandle> *dst;
      if (dstHandle < 5) {
        dst = &m_stdHandles[dstHandle];
      } else {
        if (static_cast<size_t>(dstHandle - 5) >= m_fileHandles.size())
          m_fileHandles.resize(dstHandle - 5 + 1); // grow the table
        dst = &m_fileHandles[dstHandle - 5];
      }
      // Close the target handle if it was open, then make it refer to
      // the source's file or device.
      releaseHandle(*dst);
      *dst = std::move(src);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      syncJFT(dstHandle, static_cast<uint8_t>(srcHandle));
      LOG_DOS("DOS: Redirected handle ", srcHandle, " -> ", dstHandle);
    } else if (srcSlot) {
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY); // same handle
    } else {
      m_cpu.setReg16(cpu::AX, 0x06); // Invalid source handle
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x06, 0x07, 0x04, 0x01);
      LOG_DOS("DOS: Redirect handle failed — invalid source handle=",
              srcHandle);
    }
  } else if (ah == 0x3F) { // Read from File or Device
    uint16_t handle = m_cpu.getReg16(cpu::BX);
    uint16_t bytesToRead = m_cpu.getReg16(cpu::CX);
    uint16_t dx = m_cpu.getReg16(cpu::DX);
    uint32_t bufAddr = m_cpu.getSegBase(cpu::DS) + dx;

    auto *slot = handleSlot(handle);
    if (slot && (*slot)->isConsole()) {
      const uint8_t device = (*slot)->device;
      if (device <= 2) { // CON (DOS lets a program read handle 1 too)
        if (!readConsole(bufAddr, bytesToRead)) {
          // No complete line yet: run the machine (timers, scripted keys)
          // and execute the INT 21h again.
          m_cpu.setEIP(m_cpu.getInstructionStartEIP());
          if (m_idleCallback)
            m_idleCallback();
          return;
        }
      } else { // AUX / PRN: nothing to read
        m_cpu.setReg16(cpu::AX, 0);
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      }
    } else if (slot) {
      auto &fh = *slot;
      if (fh->isEMSDevice()) {
        m_cpu.setReg16(cpu::AX, 0x0000);
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
        LOG_DOS("DOS: Read from EMS device handle=", handle,
                " returned 0 bytes");
        return;
      }

      if (fh->isIsoFile()) {
        std::vector<uint8_t> buf(bytesToRead);
        size_t bytesRead = fh->isoImage->readFile(fh->isoEntry, fh->isoPos, buf);
        fh->isoPos += bytesRead;
        for (size_t i = 0; i < bytesRead; ++i) {
          m_memory.write8(bufAddr + static_cast<uint32_t>(i), buf[i]);
        }
        m_cpu.setReg16(cpu::AX, static_cast<uint16_t>(bytesRead));
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
        LOG_DOS("DOS: Read ", bytesRead, " bytes from ISO handle=", handle);
        return;
      }

      std::vector<char> buf(bytesToRead);
      fh->stream.read(buf.data(), bytesToRead);
      std::streamsize bytesRead = fh->stream.gcount();

      for (std::streamsize i = 0; i < bytesRead; ++i) {
        m_memory.write8(bufAddr + i, buf[i]);
      }

      m_cpu.setReg16(cpu::AX, static_cast<uint16_t>(bytesRead));
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DOS("DOS: Read ", bytesRead, " bytes from handle=", handle);
    } else {
      m_cpu.setReg16(cpu::AX, 0x06); // Invalid handle
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x06, 0x07, 0x04, 0x01);
    }
  } else if (ah == 0x40) { // Write to File or Device
    uint16_t handle = m_cpu.getReg16(cpu::BX);
    uint16_t bytesToWrite = m_cpu.getReg16(cpu::CX);
    uint16_t dx = m_cpu.getReg16(cpu::DX);
    uint32_t bufAddr = m_cpu.getSegBase(cpu::DS) + dx;

    auto *slot = handleSlot(handle);
    if (slot && (*slot)->isConsole()) {
      // CON (handles 0-2); AUX and PRN take the bytes
      if ((*slot)->device <= 2) {
        for (uint16_t i = 0; i < bytesToWrite; ++i) {
          writeCharToVRAM(m_memory.read8(bufAddr + i));
        }
      }
      m_cpu.setReg16(cpu::AX, bytesToWrite);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    } else if (slot) {
      auto &fh = *slot;
      if (fh->isEMSDevice()) {
        m_cpu.setReg16(cpu::AX, bytesToWrite);
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
        LOG_DOS("DOS: Ignored write of ", bytesToWrite,
                " bytes to EMS device handle=", handle);
        return;
      }
      if (fh->isIsoFile()) {
        m_cpu.setReg16(cpu::AX, 0x05); // Access denied
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        setExtendedError(0x05, 0x07, 0x04, 0x02);
        return;
      }

      if (bytesToWrite == 0) {
        // DOS semantics: a zero-length write truncates (or extends) the
        // file to the current file position.  C libraries use this for
        // O_TRUNC/ftruncate/chsize.
        fh->stream.clear();
        fh->stream.flush();
        std::streamoff pos = fh->stream.tellp();
        std::error_code ec;
        if (pos >= 0)
          fs::resize_file(fh->path, static_cast<std::uintmax_t>(pos), ec);
        fh->stream.seekp(pos);
        fh->stream.seekg(pos);
        if (pos < 0 || ec) {
          m_cpu.setReg16(cpu::AX, 0x05); // Access denied
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
          setExtendedError(0x05, 0x03, 0x04, 0x02);
        } else {
          m_cpu.setReg16(cpu::AX, 0);
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
          LOG_DOS("DOS: Truncated handle=", handle, " at ", pos);
        }
        return;
      }

      std::vector<char> buf(bytesToWrite);
      for (uint16_t i = 0; i < bytesToWrite; ++i) {
        buf[i] = m_memory.read8(bufAddr + i);
      }
      fh->stream.write(buf.data(), bytesToWrite);

      if (fh->stream.good()) {
        m_cpu.setReg16(cpu::AX, bytesToWrite);
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
        LOG_DOS("DOS: Wrote ", bytesToWrite, " bytes to handle=", handle);
      } else {
        m_cpu.setReg16(cpu::AX, 0x1D); // Write fault
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        setExtendedError(0x1D, 0x05, 0x01, 0x02);
      }
    } else {
      m_cpu.setReg16(cpu::AX, 0x06); // Invalid handle
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x06, 0x07, 0x04, 0x01);
    }
  } else if (ah == 0x41) { // Delete File
    uint16_t dx = m_cpu.getReg16(cpu::DX);
    uint32_t nameAddr = m_cpu.getSegBase(cpu::DS) + dx;
    std::string filename = readFilename(nameAddr);
    if (m_driveManager && m_driveManager->resolveCdromPath(filename)) {
      m_cpu.setReg16(cpu::AX, 0x05); // Access denied
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x05, 0x03, 0x04, 0x02);
      return;
    }
    std::string hostPath = resolvePath(filename);
    fs::path targetPath(hostPath);
    fs::path parentPath = targetPath.parent_path();
    std::error_code ec;

    if (!fs::exists(targetPath, ec)) {
      const bool parentExists =
          parentPath.empty() || fs::exists(parentPath, ec);
      uint16_t err = parentExists ? 0x02 : 0x03;
      m_cpu.setReg16(cpu::AX, err);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(err, 0x08, 0x03, 0x02);
      LOG_DOS("DOS: Delete file failed for '", hostPath,
              "' (missing target)");
    } else if (fs::is_directory(targetPath, ec)) {
      m_cpu.setReg16(cpu::AX, 0x05); // Access denied
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x05, 0x03, 0x04, 0x02);
      LOG_DOS("DOS: Delete file rejected directory '", hostPath, "'");
    } else if (fs::remove(targetPath, ec)) {
      m_cpu.setReg16(cpu::AX, 0x0000);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DOS("DOS: Deleted file '", hostPath, "'");
    } else {
      m_cpu.setReg16(cpu::AX, 0x05); // Access denied / delete failure
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x05, 0x03, 0x04, 0x02);
      LOG_ERROR("DOS: Failed to delete file '", hostPath,
                "' error=", ec.message());
    }
  } else if (ah == 0x42) { // Move File Pointer (Seek)
    uint16_t handle = m_cpu.getReg16(cpu::BX);
    uint8_t method = m_cpu.getReg8(cpu::AL);
    uint16_t cx = m_cpu.getReg16(cpu::CX); // High word of offset
    uint16_t dx = m_cpu.getReg16(cpu::DX); // Low word of offset
    int32_t offset = (cx << 16) | dx;

    auto *slot = handleSlot(handle);
    if (slot && (*slot)->isConsole()) {
      m_cpu.setReg16(cpu::AX, 0); // devices have no position
      m_cpu.setReg16(cpu::DX, 0);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    } else if (slot) {
      auto &fh = *slot;
      if (fh->isEMSDevice()) {
        m_cpu.setReg16(cpu::AX, 0x01); // Invalid function for device
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        setExtendedError(0x01, 0x07, 0x04, 0x01);
        LOG_DOS("DOS: Seek not supported on EMS device handle=", handle);
        return;
      }

      if (fh->isIsoFile()) {
        int64_t base = 0;
        if (method == 0)
          base = 0;
        else if (method == 1)
          base = static_cast<int64_t>(fh->isoPos);
        else if (method == 2)
          base = static_cast<int64_t>(fh->isoEntry.size);
        else {
          m_cpu.setReg16(cpu::AX, 0x01);
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
          setExtendedError(0x01, 0x07, 0x04, 0x01);
          return;
        }
        int64_t target = base + static_cast<int64_t>(offset);
        if (target < 0) {
          m_cpu.setReg16(cpu::AX, 0x19); // Seek error
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
          setExtendedError(0x19, 0x07, 0x04, 0x02);
          return;
        }
        fh->isoPos = static_cast<uint64_t>(target);
        uint32_t newPos = static_cast<uint32_t>(fh->isoPos);
        m_cpu.setReg16(cpu::DX, newPos >> 16);
        m_cpu.setReg16(cpu::AX, newPos & 0xFFFF);
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
        LOG_DOS("DOS: Seeked ISO handle=", handle, " to pos=", newPos);
        return;
      }

      std::ios_base::seekdir dir;
      if (method == 0)
        dir = std::ios::beg;
      else if (method == 1)
        dir = std::ios::cur;
      else if (method == 2)
        dir = std::ios::end;
      else {
        m_cpu.setReg16(cpu::AX, 0x01); // Invalid function
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        setExtendedError(0x01, 0x07, 0x04, 0x01);
        return;
      }

      fh->stream.clear(); // Clear EOF flags
      fh->stream.seekg(offset, dir);
      fh->stream.seekp(offset, dir);

      uint32_t newPos = fh->stream.tellg();
      m_cpu.setReg16(cpu::DX, newPos >> 16);
      m_cpu.setReg16(cpu::AX, newPos & 0xFFFF);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DOS("DOS: Seeked handle=", handle, " to pos=", newPos);
    } else {
      m_cpu.setReg16(cpu::AX, 0x06); // Invalid handle
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x06, 0x07, 0x04, 0x01);
    }
  } else if (ah == 0x43) { // Get/Set File Attributes
    uint16_t dx = m_cpu.getReg16(cpu::DX);
    uint8_t al = m_cpu.getReg8(cpu::AL);
    uint32_t nameAddr = m_cpu.getSegBase(cpu::DS) + dx;
    std::string filename = readFilename(nameAddr);
    uint8_t cdDriveIdx = 0;
    if (m_driveManager) {
      if (auto cdRel = m_driveManager->resolveCdromPath(filename, &cdDriveIdx)) {
        if (al == 0x00) {
          auto iso = m_driveManager->getCdromImage(cdDriveIdx);
          auto entry = iso ? iso->lookup(*cdRel) : std::nullopt;
          if (entry) {
            m_cpu.setReg16(cpu::CX, entry->dosAttributes());
            m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
          } else {
            m_cpu.setReg16(cpu::AX, 0x02); // File not found
            m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
            setExtendedError(0x02, 0x08, 0x03, 0x02);
          }
        } else if (al == 0x01) {
          m_cpu.setReg16(cpu::AX, 0x05); // Access denied
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
          setExtendedError(0x05, 0x07, 0x04, 0x02);
        } else {
          m_cpu.setReg16(cpu::AX, 0x01);
          m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
          setExtendedError(0x01, 0x07, 0x04, 0x01);
        }
        return;
      }
    }
    std::string hostPath = resolvePath(filename);

    std::error_code ec;
    if (al == 0x00) { // Get
      if (fs::exists(hostPath, ec)) {
        uint16_t attr = 0x20; // Archive
        if (fs::is_directory(hostPath, ec))
          attr = 0x10;
        m_cpu.setReg16(cpu::CX, attr);
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
        LOG_DOS("DOS: Get attributes for '", hostPath, "'");
      } else {
        m_cpu.setReg16(cpu::AX, 0x02); // File not found
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        setExtendedError(0x02, 0x08, 0x03, 0x02);
      }
    } else if (al == 0x01) { // Set (Stubbed)
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DOS("DOS: Set attributes for '", hostPath, "' (stubbed)");
    } else {
      m_cpu.setReg16(cpu::AX, 0x01); // Invalid function
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x01, 0x07, 0x04, 0x01);
    }
  } else if (ah == 0x56) { // Rename File
    uint16_t dx = m_cpu.getReg16(cpu::DX);
    uint32_t oldAddr = m_cpu.getSegBase(cpu::DS) + dx;
    std::string oldFilename = readFilename(oldAddr);
    uint16_t di = m_cpu.getReg16(cpu::DI);
    uint32_t newAddr = m_cpu.getSegBase(cpu::ES) + di;
    std::string newFilename = readFilename(newAddr);
    if (m_driveManager && (m_driveManager->resolveCdromPath(oldFilename) ||
                          m_driveManager->resolveCdromPath(newFilename))) {
      m_cpu.setReg16(cpu::AX, 0x05); // Access denied
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x05);
      return;
    }
    std::string oldHostPath = resolvePath(oldFilename);
    std::string newHostPath = resolvePath(newFilename);

    std::error_code ec;
    if (!fs::exists(oldHostPath, ec)) {
      m_cpu.setReg16(cpu::AX, 0x02); // File not found
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x02);
      LOG_DOS("DOS: Rename failed, source not found: '", oldHostPath, "'");
    } else if (fs::exists(newHostPath, ec)) {
      m_cpu.setReg16(cpu::AX, 0x05); // Access denied / already exists
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x05);
      LOG_DOS("DOS: Rename failed, destination already exists: '", newHostPath, "'");
    } else {
      fs::rename(oldHostPath, newHostPath, ec);
      if (ec) {
        m_cpu.setReg16(cpu::AX, 0x05); // Access denied
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
        setExtendedError(0x05);
        LOG_DOS("DOS: Rename failed: ", ec.message());
      } else {
        for (auto &fh : m_fileHandles) {
          if (fh && fh->path == oldHostPath) {
            fh->path = newHostPath;
          }
        }
        m_cpu.setReg16(cpu::AX, 0x0000);
        m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
        LOG_DOS("DOS: Renamed '", oldHostPath, "' to '", newHostPath, "'");
      }
    }
  } else if (ah == 0x57) { // Get/Set File Date and Time
    uint8_t al = m_cpu.getReg8(cpu::AL);
    uint16_t bx = m_cpu.getReg16(cpu::BX);
    if (!(bx >= 5 && bx - 5 < m_fileHandles.size() && m_fileHandles[bx - 5])) {
      m_cpu.setReg16(cpu::AX, 0x06); // Invalid handle
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x06);
    } else if (al == 0x00) { // Get Date and Time
      auto &fh = m_fileHandles[bx - 5];
      m_cpu.setReg16(cpu::CX, fh->fileTime);
      m_cpu.setReg16(cpu::DX, fh->fileDate);
      m_cpu.setReg16(cpu::AX, 0x0000);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DOS("DOS: Get File Date/Time handle=", bx, " time=0x", std::hex, fh->fileTime, " date=0x", fh->fileDate);
    } else if (al == 0x01) { // Set Date and Time
      auto &fh = m_fileHandles[bx - 5];
      fh->fileTime = m_cpu.getReg16(cpu::CX);
      fh->fileDate = m_cpu.getReg16(cpu::DX);
      m_cpu.setReg16(cpu::AX, 0x0000);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DOS("DOS: Set File Date/Time handle=", bx, " time=0x", std::hex, fh->fileTime, " date=0x", fh->fileDate);
    } else {
      m_cpu.setReg16(cpu::AX, 0x01); // Invalid function
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x01);
    }
  } else if (ah == 0x5A) { // Create Temporary File
    uint16_t dx = m_cpu.getReg16(cpu::DX);
    uint32_t pathAddr = m_cpu.getSegBase(cpu::DS) + dx;
    std::string dirPath = readFilename(pathAddr);
    if (m_driveManager && m_driveManager->resolveCdromPath(dirPath)) {
      m_cpu.setReg16(cpu::AX, 0x05); // Access denied
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x05);
      return;
    }
    if (!dirPath.empty() && dirPath.back() != '\\' && dirPath.back() != '/') {
      dirPath += '\\';
    }

    char tempName[16];
    std::string fullPath;
    std::string hostPath;
    bool found = false;

    for (int attempt = 0; attempt < 100; ++attempt) {
      snprintf(tempName, sizeof(tempName), "T%07u.TMP", m_tempFileCounter++);
      fullPath = dirPath + tempName;
      hostPath = resolvePath(fullPath);
      std::error_code ec;
      if (!fs::exists(hostPath, ec)) {
        found = true;
        break;
      }
    }

    if (!found) {
      m_cpu.setReg16(cpu::AX, 0x04); // Too many open files
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x04);
      return;
    }

    uint32_t appendOffset = pathAddr;
    while (m_memory.read8(appendOffset) != 0) {
      appendOffset++;
    }
    if (appendOffset > pathAddr && m_memory.read8(appendOffset - 1) != '\\' && m_memory.read8(appendOffset - 1) != '/') {
      m_memory.write8(appendOffset++, '\\');
    }
    for (size_t i = 0; tempName[i] != '\0'; ++i) {
      m_memory.write8(appendOffset++, static_cast<uint8_t>(tempName[i]));
    }
    m_memory.write8(appendOffset, 0);

    auto fh = std::make_shared<FileHandle>();
    fh->path = hostPath;
    fh->stream.open(hostPath, std::ios::out | std::ios::binary | std::ios::trunc | std::ios::in);
    if (fh->stream.is_open()) {
      stampNow(fh->fileDate, fh->fileTime);
      uint16_t handle = storeHandle(std::move(fh));
      m_cpu.setReg16(cpu::AX, handle);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      syncJFT(handle, static_cast<uint8_t>(handle));
      LOG_DOS("DOS: Created temporary file '", hostPath, "' handle=", handle);
    } else {
      m_cpu.setReg16(cpu::AX, 0x03); // Path not found
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x03);
    }
  } else if (ah == 0x5B) { // Create New File (fails if already exists)
    uint16_t dx = m_cpu.getReg16(cpu::DX);
    uint32_t nameAddr = m_cpu.getSegBase(cpu::DS) + dx;
    std::string filename = readFilename(nameAddr);
    if (m_driveManager && m_driveManager->resolveCdromPath(filename)) {
      m_cpu.setReg16(cpu::AX, 0x05); // Access denied
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x05);
      return;
    }
    std::string hostPath = resolvePath(filename);

    std::error_code ec;
    if (fs::exists(hostPath, ec)) {
      m_cpu.setReg16(cpu::AX, 0x50); // File already exists
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x50);
      LOG_DOS("DOS: Create New File failed, '", hostPath, "' already exists");
      return;
    }

    auto fh = std::make_shared<FileHandle>();
    fh->path = hostPath;
    fh->stream.open(hostPath, std::ios::out | std::ios::binary | std::ios::trunc | std::ios::in);
    if (fh->stream.is_open()) {
      stampNow(fh->fileDate, fh->fileTime);
      uint16_t handle = storeHandle(std::move(fh));
      m_cpu.setReg16(cpu::AX, handle);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      syncJFT(handle, static_cast<uint8_t>(handle));
      LOG_DOS("DOS: Created new file '", hostPath, "' handle=", handle);
    } else {
      m_cpu.setReg16(cpu::AX, 0x03); // Path not found
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x03);
    }
  } else if (ah == 0x68 || ah == 0x6A) { // Commit File (Flush Buffers)
    uint16_t bx = m_cpu.getReg16(cpu::BX);
    if (bx <= 4) {
      m_cpu.setReg16(cpu::AX, 0x0000);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
    } else if (bx >= 5 && bx - 5 < m_fileHandles.size() && m_fileHandles[bx - 5]) {
      if (m_fileHandles[bx - 5]->kind == FileHandle::Kind::File)
        m_fileHandles[bx - 5]->stream.flush();
      m_cpu.setReg16(cpu::AX, 0x0000);
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() & ~cpu::FLAG_CARRY);
      LOG_DOS("DOS: Committed file handle ", bx);
    } else {
      m_cpu.setReg16(cpu::AX, 0x06); // Invalid handle
      m_cpu.setEFLAGS(m_cpu.getEFLAGS() | cpu::FLAG_CARRY);
      setExtendedError(0x06);
    }
  }
}

} // namespace fador::hw
