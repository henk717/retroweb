# RetroWeb

RetroWeb was born out of frustration that existing projects are all closed off, if the internet were to die or they were forced to shut down your retro internet dies with it.
This project aims to help you get your own local proxy with all the bells and whistles, modem included!

### Features

- Caching proxy that automatically fetches and caches content from ProtoWeb and Archive.org
- Browservice clone that helps you browse the modern web on your old PC, but this time integrated into your browsers addressbar and with your own systems already installed browser so you do not depend on our updates to stay secure. Optional support for your favorite Manifest V3 adblock extention.
- A fully emulated BBS with DOS Door game support, no extra installs needed! (Bring your own games for the full experience)
- Built in internal e-mail server including emulated webmails for multiple providers (Intentionally only internal emulation)
- Basic MSN Messenger (Sign up for Hotmail internally), AIM and Xfire emulation! (Both of these sign up on aol.com)
- A VModem style serial modem emulator, all you need is com2com/socat or a serial cable to your real hardware!
- A real SIP modem that lets you dial or be dialed, host your own ISP, bridge your PC, or connect to your favorite real BBS
- A properly configured SIP server, turn it on and you are now ready for real connections from your ATA boxes or other people at the best quality! (People can only dial what you define)
- A SIP client that can register on your real SIP accounts, you can use this project to host a real dialable number with your carrier!
- RetroScript to let you create your own basic dynamic websites
- Automatic docker management so you can host legacy sites internally using whatever dependencies you need, you make the docker we launch it when needed!
- Single binary with almost no dependencies (only browservice needs a browser on the host) that works across Windows and Linux on x64 and ARM64. Yes you read that right, you can share the same binary between your different operating systems.

### Installation

Installing RetroWeb is extremely simple, its a portable binary!
Simply download it from https://github.com/henk717/retroweb/releases and run the .com file from the commandline/terminal.
For Windows users a start.cmd is present so you can launch it easier (Windows has execution bugs on its end when opening the .com directly from the file browser)

### Browservice (modern sites on port 88)

RetroWeb has a browservice inspired feature that allows you to browse the modern web from your retro PC through the proxy.
While it does work over dialup, dialup is way to slow to get a comfortable browsing experience so it is recommended to use it over the proxy.

Our version of browservice was made for IE5+ but has also been tested on newer versions of Netscape.
Unlike the original project we do not bundle a browser engine, you will need to supply your own.

For Windows RetroWeb will automatically build its helper that can use MSEdge Webview if it is available and if not use your regular Microsoft Edge, if neither is available it may use Chrome but this is untested.
For Linux RetroWeb can integrate with your systems chromium (Tested with the regular .deb chromium on Debian).

This means that security updates are automatically handled by your OS, you do not need a newer RetroWeb version for secure browsing.

Our version of Browservice also comes with adblock extention support but these are not included, you can add your favorite manifest V3 adblocker in the data/adblock folder.
This may or may not work depending on your native browser it was able to find.

### MSN Messenger

The supported and tested versions of MSN Messenger are the newer versions of 4.7 in Windows XP and MSN Messenger 5 and 6.
Older versions of Windows XP use a MSN Messenger that would have forced us to store passwords insecure and their support is intentionally omitted.
Instead you can trigger MSN Messenger updates by adding setup.exe in the data/messenger-updates folder.

To sign up for MSN Messenger visit http://hotmail.com inside the environment.
You will also need working https support, you can download your own customized certificate from http://retroweb.org/ this certificate is unique to each instance.

MSN Messenger has its own proxy settings, if you use RetroWeb as a proxy instead of as a modem you will need to set the http proxy manually before it works.

### AIM / Xfire

AIM and Xfire are currently a bundled implementation sharing the same contacts, to use them visit aol.com and sign up for an aol e-mail account this will also automatically give you an Xfire sign in.

You may also need working https support, you can download your own customized certificate from http://retroweb.org/ this certificate is unique to each instance.

When you are using Xfire without the dialup you must edit your systems hostfile so that cs.xfire.com points to your proxy IP.
For AIM you will need to customize the server it connects to in the settings (The Netscape 7 AIM gives this option) when you use it outside of the Modem environment.

### Serial Modem

RetroWeb can act as a serial modem for your retro PC or VM, if you have a real serial port either on the moderboard or over USB all you need to do is enable this feature in the settings with your desired baud rate.

If you would like to use this combined with virtual machines you will need a virtual serial cable, for windows you can use com2com and for Linux you can use socat to create your serial pair. Always put the modem on the opposite port of your VM.

### SIP Dial-Up Gateway

RetroWeb has a SIP server on board that can be enabled with a single setting, this will allow your ATA boxes to connect.
In addition you can define inbound SIP lines here where it will register as a softphone, this will allow you to host your own real dial-up provider over existing SIP infrastructure.

Keep in mind the stability and quality of this depends heavily on the providers and codecs used. Testing has proven that the main reason why people think SIP is bad is just bad inter provider connectivity. For the best results stay within one provider or ideally use the built in SIP server directly.

ATA's also matter, not all of them have a modem mode, the following is the configuration for the PAP2T/SPA112:

- Register: Yes
- Make Call Without Reg: No
- NAT Mapping Enable / NAT Keep Alive Enable: yes
- UserID / Password: As you configured or any if not configured
- Preferred Codec: G771u and G771a with the primary depending on your prefer A-law setting
- Use Pref Codec Only: yes
- Silence Supp Enable: no
- Echo Canc Enable / Echo Canc Adapt Enable / Echo Supp Enable: no
- FAX CED Detect Enable / FAX CNG Detect Enable: no
- FAX Passthru Method: none
- FAX Process NSE: no (This is sometimes a dropdown of the previous)
- Modem Line: yes
- Network Jitter Level: High, very high or extremely high depending on distance or network quality
- Call Waiting Serv: no
- Dial Plan: (xx.)

### Custom phone numbers

RetroWeb has 5 built in numbers:
1: RetroWeb with 56K emulation (additional latency / loss meant for the serial cable mode without real connections)
2: RetroWeb at native speed
3: Your own network with 56K emulation (Only if internet access is enabled)
4: Your own network at native speed
5: The BBS without PPP first

If you like more numbers these can be configured from the setup panel and mapped to various things:
Telnet: Specify the destination telnet server, retroweb will simulate the modem
SIP: Dial real BBS's and Dialup providers using SIP
Serial modem: Your own com port is the destination, this is meant for the SIP server / inbound numbers so others can dial your real machine
Interactive Console: Spawns an interactive program as if its running inside the commandline, for example cmd.exe itself
Host program: A program using stdin / stdout

### Building the project from source

RetroWeb has only beeen tested for compilation on Linux / WSL2, the resulting binary also works on Windows.
You need the following packages installed as well as rust (From rustup that part is important):

```sh
sudo apt-get install git build-essential curl unzip patch xz-utils cmake perl
```

Then simply run ./build-ape.sh --release to generate the release build.

Building natively without ape might be possible, but to obtain its internal helper processes the ape build must be run once to ensure you have all of them.
