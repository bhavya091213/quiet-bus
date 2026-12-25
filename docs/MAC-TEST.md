# Try Quietbus on your Mac

You do not need to know anything about audio. Allow about half an hour. Nobody
has tried these steps with a real microphone yet, so something may go wrong.
That is what this test is for.

You need a Mac with Apple silicon and macOS 14.4 or later, headphones, Xcode's
command line tools, Rust 1.96 or newer and CMake 3.28 or newer. The first build
also needs the internet.

**Put on headphones and turn the Mac's volume low before you start.** With
speakers, your mic can pick up what they play and cause an echo or a loud
squeal. If anything gets loud, take the headphones off, then turn off
**Send my mic** and **Mix apps**.

Type the commands in Terminal, in the main folder of this repository.

## 1. Build

```bash
drivers/macos/scripts/build.sh
packaging/macos/build-app.sh
```

This installs nothing. The app is then at `target/macos/Quietbus.app`.

## 2. Install the virtual mic

Quietbus Mic is a pretend microphone. Quietbus puts your cleaned-up voice into
it, and Discord or Zoom listens to it.

Leave any call first: all sound on the Mac stops for a moment.

```bash
drivers/macos/scripts/install.sh
```

Type `y`, then your Mac password. Terminal shows nothing while you type it.

Open the app Audio MIDI Setup. **Quietbus Mic** should be in its list. If it is
not, restart the Mac and look again. If it is still missing, stop here and
report that.

Leave your Mac's own sound output as it is. Never choose Quietbus Mic there.

## 3. Send your mic

```bash
open target/macos/Quietbus.app
```

1. On the left, under **They hear**, choose your microphone. **System
   microphone** follows the input that your Mac uses.
2. Press **Send my mic**. macOS asks whether Quietbus may use the microphone.
   Allow it.
3. Speak. The bar beside **Mute** should move, and the line under **They hear**
   should say "Pick Quietbus Mic as the mic in your call or game."

If **Send my mic** has only an outline, it is on but not working. The text below
it says why. Fix that, then press **Try again**.

If you refused by mistake, open System Settings, Privacy & Security, Microphone,
turn Quietbus on, then quit Quietbus and open it again. If you build the app
again, macOS may ask again.

Closing the window does not stop the sound. To get the window back, click
Quietbus in the Dock, or its icon in the menu bar and then **Open Quietbus**. To
quit, choose **Quit** in that menu or press Cmd+Q.

## 4. Listen to yourself

In the audio settings of Discord or Zoom, choose **Quietbus Mic** as the
microphone. Leave the speaker setting as it is.

Use the app's own mic test first, before you call anyone. For a fair test, turn
off the noise removal in Discord or Zoom, or both will work on your voice.

## 5. Try the noise removal

Record or listen to the same sentence with each choice:

1. Press **Fan and hum** so that its light is off, and choose **Off** in the list.
   This is your plain voice.
2. Turn **Fan and hum** on and press **Sample my room**. Stay quiet for about
   four seconds, with your fan or AC running as usual. The note then says "Your
   room is sampled."
3. Choose **RNNoise**, then **DeepFilterNet3**. Try each with **Fan and hum** on
   and off, and type on your keyboard while you talk.
4. Try the buttons **Gaming**, **Meeting** and **Maximum**. They set the choices
   above for you. In this version, Meeting and Maximum do the same.

The list shows the delay that each choice adds. If your voice sounds thin or
watery, lower **Remove** or **Strength**.

## 6. Mix your apps

1. Play some quiet music, then press **Mix apps** on the right.
2. macOS asks whether Quietbus may record the sound of other apps. Allow it.
   This is a different permission from the microphone.
3. Move the app's volume and press its **Mute**.

If a strip says "No sound arrives" while its app is playing, open System
Settings, Privacy & Security, Screen & System Audio Recording (the name differs a
little between macOS versions). Allow Quietbus to record system audio, then quit Quietbus and open it
again. For an app that is quiet, such as Discord while nobody talks, that message
or "Playing silence" is normal. If your apps fall silent, turn **Mix apps** off.

## 7. Add a plugin

Skip this if you have no VST3 effect. Quietbus looks in
`/Library/Audio/Plug-Ins/VST3` and in the same folder inside your own `Library`.
No commercial plugin has been tried yet. If one crashes, Quietbus stops with it.

1. Click the microphone or an app to select it, then press **Add a plugin**.
2. Wait until the search is done, then press **Add** beside an effect you trust.
3. Press **Open** to see the plugin's own window, and change something you can
   hear.
4. Press the plugin's name to switch it off and on. Press **×** to remove it.

If Quietbus closes unexpectedly, open it again. If it was within 10 seconds of the
plugin starting, the plugin stays off until you press **Try again**.

## 8. What to report

The line at the bottom of the window shows most of this:

| Look or listen for | Report |
|---|---|
| Delay | "... ms from your mic to the call" and "You hear apps ... ms late" for each choice, and whether you notice it |
| Dropouts | "No dropouts", or the number after a few minutes of talking. Does it keep going up? |
| Clicks, crackle, robot voice | When it happens and which choices were on |
| Voice quality | Which choice sounded best, and which removed parts of words |
| CPU | "...% of this computer's CPU" while you talk |
| Messages | The exact words of any warning in the window |

Add your Mac model, macOS version, microphone and headphones, and say whether
the headphones use Bluetooth. Please also try unplugging your microphone and
plugging it back in.

## Undo everything

1. In Discord or Zoom, choose your normal microphone again.
2. Quit Quietbus from its menu bar icon.
3. Remove the virtual mic. This asks for your password and stops all sound for a
   moment:

   ```bash
   drivers/macos/scripts/uninstall.sh
   ```

4. In System Settings, Privacy & Security, turn Quietbus off under Microphone
   and under Screen & System Audio Recording.
5. Drag `target/macos/Quietbus.app` to the Trash.

The uninstaller deletes nothing. It moves the driver to `retired-drivers` in
`~/Library/Application Support/Quietbus`, where your settings are too. You can
drag that `Quietbus` folder to the Trash as well.
