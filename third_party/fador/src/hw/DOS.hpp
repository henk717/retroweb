#pragma once
#include "../cpu/CPU.hpp"
#include "../memory/MemoryBus.hpp"
#include "../memory/himem/HIMEM.hpp"
#include "CivilTime.hpp"
#include "DriveManager.hpp"
#include "cdrom/Mscdex.hpp"
#include <cstdint>
#include <filesystem>
#include <fstream>
#include <functional>
#include <memory>
#include <string>
#include <vector>

namespace fador::hw {

class KeyboardController;
class DPMI;
class CMOSRTC;

class DOS {
public:
  DOS(cpu::CPU &cpu, memory::MemoryBus &memory);
  ~DOS() = default;

  // Returns true if the interrupt was handled by HLE
  bool handleInterrupt(uint8_t vector);

  // Keyboard access for INT 21h console input functions
  void setKeyboard(KeyboardController &kbd) { m_kbd = &kbd; }
  void setInputPollCallback(std::function<void()> cb) {
    m_pollInput = std::move(cb);
  }
  void setIdleCallback(std::function<void()> cb) {
    m_idleCallback = std::move(cb);
  }
  // Receives every character written to the console (CON output through
  // INT 21h, INT 29h and handles 1/2), e.g. for --console-log.
  void setConsoleTap(std::function<void(uint8_t)> cb) {
    m_consoleTap = std::move(cb);
  }
  // Standard input from host data instead of the keyboard (--stdin=FILE),
  // like "PROGRAM < FILE": handle 0 reads return its bytes, then EOF.
  void setStdinData(std::string data) {
    m_stdinData = std::move(data);
    m_stdinPos = 0;
    m_stdinFromData = true;
  }

  // DPMI host wiring
  void setDPMI(DPMI *dpmi) { m_dpmi = dpmi; }

  // ── DOS clock ──
  // Like MS-DOS's CLOCK$ driver, the time of day is the BIOS tick count at
  // 0040:006Ch and DOS keeps the date itself, advancing it when the BIOS
  // midnight flag (0040:0070h) is set.  AH=2Bh/2Dh set the date / tick
  // count and, as DOS 3.3+ does, also the RTC.
  struct ClockReading {
    CivilDateTime dateTime;
    int hundredths = 0;
    int weekday = 0; // 0 = Sunday
  };
  ClockReading readClock();
  // Date at start-up (the host's local date until main sets the start time).
  void setDate(int year, int month, int day);
  void setRTC(CMOSRTC *rtc) { m_rtc = rtc; }

  // Drive manager wiring
  void setDriveManager(DriveManager *dm);
  DriveManager *getDriveManager() { return m_driveManager; }

  // Access to HIMEM (XMS) for BIOS dispatch wiring
  memory::HIMEM *getHIMEM() { return m_himem.get(); }

  // Initialization (PSP setup, etc.)
  void initialize();

  bool isTerminated() const { return m_terminated; }
  bool getVerifyFlag() const { return m_verifyFlag; }
  void resetTerminated() { m_terminated = false; }
  uint8_t getExitCode() const { return m_exitCode; }
  uint16_t getPSPSegment() const { return m_pspSegment; }
  void setPSPSegment(uint16_t seg) {
    m_pspSegment = seg;
    m_currentPSPValue = seg;
  }
  void setProgramPath(const std::string &path) { m_programPath = path; }
  std::string getProgramPath() const { return m_programPath; }

  // Memory allocation for internal use (ProgramLoader)
  uint16_t allocateMemory(uint16_t paragraphs, uint16_t owner = 0xFFFF);
  bool freeMemory(uint16_t segment);
  // Largest block AH=48h could allocate now (adjacent free blocks merge).
  uint16_t largestFreeBlock();
  // Shrinks the block of the current PSP to `paragraphs` and frees the
  // rest (the shell keeps only a small resident part, like COMMAND.COM).
  bool shrinkCurrentPSPBlock(uint16_t paragraphs);
  // Allocates an environment block holding `vars` ("NAME=VALUE" each) and
  // the program name; returns its segment or 0.
  uint16_t buildEnvironment(const std::vector<std::string> &vars,
                            const std::string &programName);
  // Frees every memory block owned by `psp` (process termination).
  void freeBlocksOwnedBy(uint16_t psp);

  bool isExecTriggered() const { return m_execTriggered; }
  void clearExecTriggered() { m_execTriggered = false; }

  bool isParentRestored() const { return m_parentRestored; }
  void clearParentRestored() { m_parentRestored = false; }

  // VROOMM Overlay Support
  struct NESegment {
    uint16_t fileOffsetSector; // Offset in sectors from start of file
    uint16_t length;           // Length in bytes (0 = 64KB)
    uint16_t flags;
    uint16_t minAlloc;      // Minimum paragraphs to allocate
    uint16_t loadedSegment; // Actual emulated segment, 0 if not loaded
  };
  struct FBOVOverlay {
    uint16_t overlayId;     // Borland overlay identifier used by INT 3Fh
    uint32_t fileOffset;    // Absolute file offset of the FBOV block
    uint32_t fileSize;      // Size of the FBOV block in bytes
    uint32_t auxOffset;     // FBOV header auxiliary offset field
    uint32_t auxCount;      // FBOV header auxiliary count field
    uint16_t loadedSegment; // Actual emulated segment, 0 if not loaded
  };
  void clearOverlayInfo();
  void setNEInfo(const std::string &path, uint16_t alignShift,
                 const std::vector<NESegment> &segments,
                 uint16_t initialLoadSegment);
  void setFBOVInfo(const std::string &path,
                   const std::vector<FBOVOverlay> &overlays);

  struct ProcessState {
    // CPU registers & segment info
    std::array<uint32_t, 8> regs;
    std::array<uint16_t, 6> segRegs;
    std::array<uint32_t, 6> segBase;
    bool is32BitCode;
    bool is32BitStack;
    uint32_t eip;
    uint32_t eflags;
    uint32_t cr0 = 0;
    cpu::DescriptorRegister gdtr = {0, 0};
    cpu::DescriptorRegister idtr = {0, 0};
    cpu::DescriptorRegister ldtr = {0, 0};
    cpu::DescriptorRegister tr = {0, 0};
    uint16_t ldtrSelector = 0;
    uint16_t trSelector = 0;

    // CPU HLE stack
    std::vector<cpu::CPU::HLEFrame> hleStack;

    // DOS state
    uint16_t pspSegment;
    uint16_t currentPSPValue;
    uint32_t dtaPtr;
    std::string programPath;
    uint16_t m_neAlignShift;
    uint16_t m_neInitialLoadSegment;
    std::vector<NESegment> m_neSegments;
    std::vector<FBOVOverlay> m_fbovOverlays;

    // Directory state
    std::string currentDir;
    std::string dosCurrentDir;

    // File handles count for resource cleanup
    size_t fileHandlesCount = 0;

    // Memory tracker: child memory segment to free on return
    uint16_t childMemorySeg = 0;
    uint16_t childEnvSeg = 0; // saved env segment (PSP:0x2C may be overwritten by DPMI)
  };

  // Set the working directory to the program's parent directory
  void setProgramDir(const std::string &programPath);

  void writeCharToVRAM(uint8_t c); // Teletype-style output to B800 VRAM

  // Memory Control Block (MCB)
  struct MCB {
    uint8_t type;   // 'M' (0x4D) or 'Z' (0x5A)
    uint16_t owner; // 0x0000 if free, 0x0008 if system, or PSP segment
    uint16_t size;  // size in paragraphs (16 bytes)
    uint8_t reserved[3];
    char name[8];
  };

  MCB readMCB(uint16_t segment);
  void writeMCB(uint16_t segment, const MCB &mcb);
  void dumpMCBChain();

private:
  // HIMEM (XMS) support
  std::unique_ptr<memory::HIMEM> m_himem;
  std::unique_ptr<cdrom::Mscdex> m_mscdex;
  DPMI *m_dpmi = nullptr;
  DriveManager *m_driveManager = nullptr;
  cpu::CPU &m_cpu;
  memory::MemoryBus &m_memory;
  std::string m_currentDir = "."; // Host filesystem working directory
  std::string m_hostRootDir =
      ".";                     // Host path that maps to DOS drive root (C:\)
  std::string m_dosCurrentDir; // DOS-style current dir relative to drive root
                               // (no leading \)
  uint8_t m_currentDrive = 2;  // 0=A, 1=B, 2=C... default to C:
  uint32_t m_dtaPtr = 0x00000000; // Pointer to DTA (segmented)
  bool m_terminated = false;
  uint8_t m_exitCode = 0;
  bool m_ctrlBreakCheck = false;
  bool m_verifyFlag = false;
  uint32_t m_tempFileCounter = 1;
  uint16_t m_pspSegment = 0x1000;
  uint16_t m_currentPSPValue = 0x1000;
  uint16_t m_allocationStrategy = 0; // Default: 0 = First fit
  bool m_umbLinked = false;
  uint16_t m_lastErrorCode = 0;
  uint8_t m_lastErrorClass = 0;
  uint8_t m_lastErrorAction = 0;
  uint8_t m_lastErrorLocus = 0;
  void setExtendedError(uint16_t code, uint8_t errorClass = 0x01, uint8_t action = 0x01, uint8_t locus = 0x01);
  void syncJFT(uint16_t handle, uint8_t sftIndex);

  CMOSRTC *m_rtc = nullptr;
  int64_t m_dateDays = 0; // DOS date, days since 1970-01-01
  void stampNow(uint16_t &fileDate, uint16_t &fileTime);

  KeyboardController *m_kbd = nullptr;
  std::function<void()> m_pollInput;
  std::function<void()> m_idleCallback;
  std::function<void(uint8_t)> m_consoleTap;
  // Extended key handling for INT 21h AH=07h/08h
  // When DOS reads a key with ASCII=0 (extended key like arrow keys),
  // it returns AL=0 on the first call and the scancode on the next call.
  bool m_hasPendingExtKey = false;
  uint8_t m_pendingExtScancode = 0;
  // VROOMM State
  std::string m_programPath;
  uint16_t m_neAlignShift = 0;
  uint16_t m_neInitialLoadSegment = 0;
  std::vector<NESegment> m_neSegments;
  std::vector<FBOVOverlay> m_fbovOverlays;

  uint16_t loadOverlaySegment(uint16_t segIndex);
  uint16_t loadFBOVOverlay(size_t overlayIndex);

  // File handle emulation
  struct FileHandle {
    enum class Kind {
      File,
      EMSDevice,
      IsoFile,
      Console, // a standard device: `device` 0 CON in, 1-2 CON out, 3 AUX, 4 PRN
    };
    uint8_t device = 0;

    std::string path;
    Kind kind = Kind::File;
    std::fstream stream;
    std::shared_ptr<cdrom::IsoImage> isoImage;
    cdrom::IsoDirEntry isoEntry{};
    uint64_t isoPos = 0;
    uint8_t isoDriveIdx = 0;
    uint16_t fileTime = 0;
    uint16_t fileDate = 0;

    bool isEMSDevice() const { return kind == Kind::EMSDevice; }
    bool isIsoFile() const { return kind == Kind::IsoFile; }
    bool isConsole() const { return kind == Kind::Console; }
  };
  std::vector<std::shared_ptr<FileHandle>> m_fileHandles;
  uint16_t storeHandle(std::shared_ptr<FileHandle> fh);

  // Handles 0-4 (CON in, CON out, CON err, AUX, PRN): console devices
  // unless redirected with AH=46h.  m_stdHandleStack keeps the parent's
  // set while a child (AH=4Bh) runs.
  std::array<std::shared_ptr<FileHandle>, 5> m_stdHandles;
  std::vector<std::array<std::shared_ptr<FileHandle>, 5>> m_stdHandleStack;
  void resetStdHandles();
  // The slot of a handle (standard or from the table), or null.
  std::shared_ptr<FileHandle> *handleSlot(uint16_t handle);
  void releaseHandle(std::shared_ptr<FileHandle> &slot);

  // CON input through handle reads: the cooked line being typed and the
  // completed line not yet returned.  --stdin=FILE replaces the keyboard.
  std::string m_conLine;
  std::string m_conPending;
  bool m_stdinFromData = false;
  std::string m_stdinData;
  size_t m_stdinPos = 0;
  // true: AX/CF are set; false: the caller rewinds and retries later
  bool readConsole(uint32_t bufAddr, uint16_t count);

  static constexpr uint16_t FIRST_MCB_SEGMENT = 0x0800;
  // Size of the free block left below the first program (see initialize()).
  static constexpr uint16_t LOW_FREE_HOLE_PARAS = 4;
  static constexpr uint16_t LAST_PARA = 0x9FFF;

  void handleDOSService();                 // INT 21h
  void handleMemoryManagement();           // AH=48h, 49h, 4Ah
  void handleFileService();                // AH=3Ch-43h, 45h, 46h, 56h, 57h
  void handleDirectoryService();           // AH=39h, 3Ah, 3Bh, 47h
  void handleDriveService();               // AH=0Eh, 19h, 36h
  void handleDirectorySearch();            // AH=4Eh, 4Fh
  void terminateProcess(uint8_t exitCode, uint8_t exitType = 0, uint16_t residentParas = 0); // AH=4Ch, AH=31h or INT 20h
  void resizeTSRBlock(uint16_t segment, uint16_t requested);

  // FindFirst/FindNext search state
  struct SearchResult {
    std::string name;
    uint8_t dosAttr = 0x20;
    uint16_t dosTime = 0;
    uint16_t dosDate = 0;
    uint32_t fileSize = 0;
  };
  std::vector<SearchResult> m_searchResults;
  size_t m_searchIndex = 0;
  std::string m_searchPattern;
  std::string m_searchDir;

  // Helpers
  std::string readDOSString(uint32_t address); // Read '$' terminated string
  std::string readFilename(uint32_t address);  // Read null-terminated string
  // INT 21h/60h semantics: "X:\\DIR\\FILE" in upper case, relative to the
  // current drive/directory, "." and ".." collapsed.  Empty if the drive is
  // not mounted.
  std::string canonicalDosPath(const std::string &path) const;
  // Fresh environment block for an EXEC'd child: the variables of
  // `sourceSeg` followed by the child's own program name.  Returns the
  // segment (0 when out of memory).
  uint16_t buildChildEnvironment(uint16_t sourceSeg, const std::string &programName);
  std::string resolvePath(
      const std::string &path); // Resolve relative paths against m_currentDir
  std::string
  hostToDosPath(const std::string &hostPath); // Convert host path to DOS path
  std::string
  dosToHostPath(const std::string &dosPath); // Convert DOS path to host path

  std::vector<ProcessState> m_processStack;
  uint8_t m_lastChildExitCode = 0;
  uint8_t m_lastChildExitType = 0;
  bool m_execTriggered = false;
  bool m_parentRestored = false;
};

} // namespace fador::hw
