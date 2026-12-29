<p align="center">
  <img src="app/public/logo.png" alt="Pith logo" width="80" height="80" />
</p>

<h1 align="center">Pith</h1>

<p align="center">
  Save your ideas, plans, and everyday notes. Ask Pith anything about them.
</p>

<p align="center">
  <a href="static/marketing.mp4">
    <img src="static/marketing.gif" alt="Pith in dark mode showing a quick note about a food tour and a Kyoto itinerary built from saved notes. Open the video." width="960" />
  </a>
</p>

## Download Pith

Choose the latest installer for your computer.

| Your computer | Download | How to install |
| --- | --- | --- |
| Mac with Apple silicon (M1 or newer) | [Download for Mac (.dmg)](https://github.com/fertile-org/pith/releases/latest/download/Pith-mac-arm64.dmg) | Open the file and drag Pith to Applications. |
| Mac with Intel | [Download for Intel Mac (.dmg)](https://github.com/fertile-org/pith/releases/latest/download/Pith-mac-x64.dmg) | Open the file and drag Pith to Applications. |
| Windows (64-bit) | [Download for Windows (.exe)](https://github.com/fertile-org/pith/releases/latest/download/Pith-windows-x64.exe) | Open the file and follow the prompts. |
| Ubuntu or Debian (64-bit Intel or AMD) | [Download for Linux (.deb)](https://github.com/fertile-org/pith/releases/latest/download/Pith-linux-amd64.deb) | Open the file and choose **Install**. |

Unsure which Mac you have? Open **Apple menu → About This Mac** and check the chip or processor.

## Try your first note

1. Open Pith, choose an empty folder for your notes, enter your name, and click **Continue**.
2. Choose an AI assistant marked **Ready**, then click **Open Pith**. If none are ready, follow the setup instructions on screen.
3. Click **Capture**, type “Sam shipped the new checkout page today,” and press **Enter**.
4. Open **Ask** and try “What did Sam ship today?” Click **View** to see the original note.

Pith saves notes on your computer. Your chosen AI assistant processes them to organize updates and answer questions.

[Installation help and release notes](https://github.com/fertile-org/pith/releases/latest) · [Report a problem](https://github.com/fertile-org/pith/issues)

## External memory access

Default builds expose no external endpoint. Optional local stdio exists only in `external-memory` feature builds, stays default-deny, and is not a public listener. Real-client connection, owner-KB use, write tools, and background registration remain withheld. A receiving application may forward or retain returned text; revocation does not delete copies that already left Pith.
