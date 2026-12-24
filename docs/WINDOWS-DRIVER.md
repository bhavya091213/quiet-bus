# Our own Windows cable: research

> **Research only, 24 December 2026.** Nothing here was built, run or decided.
> It comes from web pages, and nobody has read the third-party drivers' code. The
> decision that counts is in [DECISIONS.md](DECISIONS.md): use VB-CABLE.

Can Quietbus replace VB-CABLE with its own virtual cable?

**Yes by licence, but shipping it is hard.** Microsoft's sample drivers may be
changed and shipped. The real costs are kernel work, Microsoft's tests and signing.

**Recommendation:** keep VB-CABLE for the first releases and measure it. Build a
prototype only if its delay turns out to be a problem, and only on a spare test
PC. Pay for signing only if the prototype beats VB-CABLE and passes Microsoft's
audio tests.

## Code we could start from

| Code | Licence | Use |
|---|---|---|
| Microsoft SimpleAudioSample | MS-PL [1][2] | Best base. One speaker and one microphone, but the microphone only plays a test tone [3] |
| Microsoft SYSVAD | MS-PL [1][4] | Reference for small buffers. Too large as a base |
| Virtual-Audio-Driver | MIT, with MS-PL parts [5][6] | Study only. It calls itself beta |
| AudioMirror | Says MIT, but derived from SYSVAD [7] | Shows how to route speaker to microphone. Treat it as MS-PL |

Source code that contains Microsoft's must stay under MS-PL, with the full licence
and all notices [1]. It would need its own folder and licence file, and the rest of
Quietbus could stay MIT. That is our reading, not legal advice.

## What we would have to write

These points are our own reasoning, except where a source is given.

- One fixed ring buffer per cable in place of the test tone and the file writer.
  The speaker side writes, the microphone side reads, and silence fills gaps.
- One clock for both sides of a cable, so they never drift apart.
- Small buffers. The driver must declare its smallest size, or apps get 10 ms [8].
- 48 kHz stereo only, and a fixed number of cables, two to four.
- Sleep, removal, upgrades and Windows' memory integrity setting.

No source gives a delay for this design or for VB-CABLE. An app that records in
10 ms blocks stays that slow with any cable.

## Signing

- From the second half of 2027, drivers for retail PCs must pass Microsoft's
  Hardware Lab Kit (HLK) tests and be signed through its compatibility program
  (WHCP). The simpler attestation signing is then for testing only. Existing
  partners have until the first half of 2028 [9].
- Drivers that are already signed and installed keep working. How retail Windows
  will treat attestation-signed drivers is not decided [9].
- Registering needs an EV certificate, a Microsoft Entra administrator account, a
  legal contact and signed agreements [10][11]. The page is written for
  organisations. We found no Microsoft page that says individuals are accepted.
- One vendor sells EV certificates to sole proprietors for $359 a year, plus $379
  for a hardware key if one is needed [12]. The holder's verified name is then
  visible as the signer. Other vendors were not compared.
- SignPath Foundation signs open source programs for free [13]. That could suit
  the app and the installer, but it does not replace Microsoft's signature on a
  driver.

Never ask users to turn on test signing instead. Riot says that Vanguard may then
refuse to run [14].

## Anti-cheat

We found no official statement for or against signed virtual audio drivers. A new
and unknown driver probably carries more risk than VB-CABLE. FACEIT once blocked a
signed open source driver because cheats used the same certificate [15]. Only
tests with real games settle this.

## If we ever do it

| Step | Go on only if |
|---|---|
| 1. Measure delay and games with VB-CABLE | The numbers show a need |
| 2. Prototype on a separate test PC, never the gaming PC | One hour without dropouts |
| 3. Harden it with Driver Verifier, sleep and reinstalling | A clean night |
| 4. Run the HLK audio tests, before paying for anything | They pass |
| 5. Get the certificate, register and submit | Microsoft signs it |
| 6. Small beta with the games people play | Nothing is blocked |

Keep VB-CABLE as the fallback even then. We found no estimate of how long this
takes. Every later security fix needs the same signing.

## To decide first

1. Is owning a kernel driver worth it if VB-CABLE is fast enough?
2. Who is the publisher: a person, whose name is shown, or a company?
3. Are about $360 to $740 in the first year, a yearly renewal and a spare PC
   acceptable? This uses the one vendor above.
4. Is an MS-PL folder in this repository acceptable?

VB-Audio's licensing page is reported to allow its unchanged VB-CABLE package
inside another installer, if users can see that it is VB-Audio's donationware. It
does not allow that for A+B and C+D [16]. Read that page again before relying on it.
SignPath does not accept projects with proprietary parts [13], so linking to the
download, as the installer does now, is simpler.

## How sure we are

- **High:** licences, the need for Microsoft's signature, the 2027 direction.
- **Medium:** costs, and whether an individual is accepted.
- **Low:** anti-cheat, delay gained, and how hard the HLK tests are.

Check Microsoft's rules again in the middle of 2027.

## Sources

Sources 1 and 9 were opened twice. The others were read once, through a tool that
summarises pages. Source 14 was seen only as a search result.

1. [MS-PL text](https://raw.githubusercontent.com/microsoft/Windows-driver-samples/main/LICENSE)
2. [SimpleAudioSample](https://learn.microsoft.com/en-us/samples/microsoft/windows-driver-samples/simple-audio-sample-device-driver/)
3. [Its stream code](https://raw.githubusercontent.com/microsoft/Windows-driver-samples/main/audio/simpleaudiosample/Source/Main/minwavertstream.cpp)
4. [SYSVAD, with notes on the HLK tests](https://learn.microsoft.com/en-us/samples/microsoft/windows-driver-samples/sysvad-virtual-audio-device-driver-sample/)
5. [Virtual-Audio-Driver](https://github.com/VirtualDrivers/Virtual-Audio-Driver)
6. [Its third-party notices](https://raw.githubusercontent.com/VirtualDrivers/Virtual-Audio-Driver/main/THIRD_PARTY_NOTICES.md)
7. [AudioMirror](https://github.com/JannesP/AudioMirror)
8. [Low-latency audio](https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/low-latency-audio)
9. [Driver certification changes, 18 December 2026](https://techcommunity.microsoft.com/blog/hardware-dev-center/driver-certification-requirements-are-changing-attestation-signing-for-testing-w/4583417)
10. [Hardware program registration](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/hardware-program-register)
11. [EV certificate requirement](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/code-signing-reqs)
12. [SSL.com EV certificate for sole proprietors](https://www.ssl.com/products/software-integrity/code-signing/ev-sole-proprietor/)
13. [SignPath Foundation terms](https://signpath.org/terms)
14. [Riot on test signing](https://support.riotgames.com/en-us/riot/security/restore-windows-security-to-normal-state)
15. [PawnIO report on FACEIT](https://github.com/namazso/PawnIO.Setup/issues/1)
16. [VB-Audio licensing](https://vb-audio.com/Services/licensing.htm)
