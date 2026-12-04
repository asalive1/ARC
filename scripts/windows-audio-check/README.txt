ARC Experimental Audio Check - local test only

This is not the ARC worker or a production installer. It does not connect to
the ARC API, control routes, or implement output ownership fencing. It has not
passed hardware, release, or complete license review. Do not redistribute it.
Use only a test RTP source and a test audio output that is not used by a live
route. The check starts audio on the selected output and stops after the chosen
duration or Ctrl+C.
See THIRD-PARTY-NOTICES.txt and the notices folder for the candidate inventory.

1. Double-click List-Devices.cmd. Copy the full endpoint ID for your test
   output, including both sets of braces.
2. Open config.json in Notepad. Replace REPLACE_WITH_RTP_ADDRESS with the
   test source's multicast group or local unicast bind address, and replace
   REPLACE_WITH_ENDPOINT_ID with the copied endpoint ID. Set port and
   payloadType to the source's actual values. Valid payload types are 96-127.
3. This configuration expects stereo, 48 kHz RTP L24, converted to 16-bit
   PCM and then to the WASAPI device's supported format (for example float).
   For L16 instead, change kind to rtp_l16. For L24
   multicast on a multi-interface host, the optional multicastInterface
   field may specify the receive interface. On Windows, use the audio NIC's
   IPv4 address, for example "multicastInterface": "192.168.87.30", inside
   source. Keep bindAddress set to the multicast group, not the NIC address.
   Check the source's actual format.
4. Save config.json and double-click Run-Audio-Check.cmd. Listen to the test
   output. A started pipeline does not prove that packets or audible audio
   arrived. The window reports errors. Press Ctrl+C to stop early.

To uninstall, close any diagnostic windows and delete this installed folder.
No Windows service, registry setting, firewall rule, or ARC configuration is
installed. This test may need a permitted incoming UDP path. Do not disable
your firewall; ask an administrator for a narrowly scoped test rule if needed.
