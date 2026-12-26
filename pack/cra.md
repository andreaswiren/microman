# {{NAME}} {{VERSION}}: report for the Cyber Resilience Act

Made by the build on {{DATE}} from what is in this release. It is a working
paper for Regulation (EU) 2024/2847, not a declaration of conformity and not
legal advice.

## Product

| | |
| --- | --- |
| Product | {{NAME}} {{VERSION}}, a Windows program that runs virtual machines |
| Made by | {{PUBLISHER}} |
| Source | {{REPOSITORY}} |
| Releases | {{RELEASES}} |
| Meant for | Separate work and admin computers on one Windows 11 PC |
| Not meant for | Servers, shared PCs, or running programs known to be hostile |

## Known vulnerabilities

The build asks osv.dev about every part and stops when one has a known
vulnerability that has not been examined. In this release:

- {{CRATES}} Rust crates in the program and {{BUILDING}} that only build it: none open
- {{PARTS}} other parts, mostly of the VM engine: {{REVIEWED}} entries examined, none open

| Entry | Part | Result | Why |
| --- | --- | --- | --- |
{{TABLE}}

Notices that are not vulnerabilities, from the same database:

{{NOTES}}

What this check cannot see: holes nobody has published yet, and holes in the C
libraries that Debian does not list. The systems and apps in the VMs are not
part of the release; they come from their own makers and update themselves.

## Annex I, part I: the product

| Requirement | How |
| --- | --- |
| No known exploitable vulnerabilities | The check above, at every build |
| Secure by default | VMs cannot reach the local network or this PC. The clipboard is the only thing shared by default. Program control (MCP) and passkeys in remote desktops are off until turned on |
| Security updates | {{NAME}} looks for new releases every 6 hours and can install them by itself. It can be turned off. Debian VMs install security updates daily |
| Protection from unauthorised access | Windows Hello, passkey or PIN per VM. Too many wrong PINs lock it for a while |
| Confidentiality | Protected VMs have encrypted disks, snapshots and TPM. Passwords, SSH keys and notes are encrypted. Not encrypted: a VM's settings, logs, shared folder and memory |
| Integrity | Downloads are checked against a SHA-256 checksum. Secure Boot and a virtual TPM for VMs that want them |
| Only the data that is needed | No account, no telemetry. {{NAME}} connects to its release page, and to the addresses in Settings when a system is made |
| Availability | Every VM is a process of its own. Snapshots and backups |
| Small attack surface | The engine is built without the parts {{NAME}} does not use, among them Vulkan, video decoding, USB from the PC, VNC and SPICE |
| Limited damage | Network traffic of VMs is handled in Rust. Limitation: the engine runs as the user, so a hole in it gives a VM what the user can reach |
| Logs | Connections, name lookups and blocked attempts per VM, and what programs did through MCP |
| Removing data | Deleting a VM deletes its folder. Uninstalling leaves VMs in place |

## Annex I, part II: handling vulnerabilities

| Requirement | How |
| --- | --- |
| Know the parts | `sbom.cdx.json` in every release: CycloneDX 1.6, all parts, not only the top level |
| Fix without delay | A new release. The program offers it within 6 hours |
| Test regularly | The checks in `tests/` before every release |
| Tell about fixed holes | `CHANGELOG.md` and the notes of the release |
| A policy and an address for reports | `SECURITY.md` |
| Safe updates | From GitHub over HTTPS, with the checksum that GitHub states |
| Free updates with a message | Yes, with the change notes |

## Not done yet

- The name and address of the maker, and how long the product is supported.
- The program has no code signature, so Windows warns at the first start.
- No outside test, no conformity assessment, no CE marking.
- Whether the regulation covers this product, and in what role, is not decided.

## Dates

Reporting of exploited vulnerabilities and serious incidents applies since 11
September 2026: a first warning within 24 hours, a full one within 72. The
other requirements apply from 11 December 2027.
