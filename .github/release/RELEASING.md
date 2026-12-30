# Making a signed release

Every Brmble since the first signed release takes what the key signs and puts it in its own place. So **each version needs a yes of the owner, for that version alone**, and nothing is signed before it.

| Who | What |
|---|---|
| The one who releases | starts the run, checks what comes out, asks the owner |
| The owner | says yes or no in the environment `release`, or lets somebody else click that, after the owner's yes to this version |

Nobody needs to see the secret half of the key, and nobody can read it back from GitHub. The public half is in `crates/brmble-app/src/update.rs`, and nowhere else.

## One release

1. **CI of the last commit on `main` is green.** Actions, "Test release", "Run workflow", on `main`. The run refuses another branch and a commit without a green CI. Its number is the version: run 35 makes `v0.1.0-test.35`.
2. **`build` and `installer` are green, and the run waits at `sign`.** GitHub asks for the approval before `installer` is done, so wait for it: if it is red, nothing can be published. Look at the commit of the run, and at the size of the zip in the log of the step "Pack". Download the artifacts `release` and `setup` if something has to be tried by hand: they are the real ones.
3. **Ask the owner:** "May Brmble 0.1.0-test.35, commit `abc1234`, be signed and published?", with what is new in it. Without the owner's yes the run stays where it is, or is rejected. Both publish nothing.
4. **After the approval** `sign`, `verify` and `publish` run by themselves, in a few minutes.
5. **Check what everybody can download now.** In an empty folder, with the bash of Git for Windows:

```bash
tag=v0.1.0-test.35
key=3e2a... # KEY in crates/brmble-app/src/update.rs, all 64 digits
gh release download "$tag" --repo brmble/brmble_rust
ls    # Brmble-Setup.exe and the zip, each with its .sha256, and the .update. Nothing else
sha256sum --check "Brmble-$tag.zip.sha256" Brmble-Setup.exe.sha256
head -n 5 "Brmble-$tag.update" > lines && cat lines    # this version, and the hash of the line above
tail -n 1 "Brmble-$tag.update" | cut -d ' ' -f 2 | xxd -r -p > signature
{ printf 302a300506032b6570032100; echo "$key"; } | xxd -r -p > public
openssl pkeyutl -verify -rawin -pubin -keyform DER -inkey public -in lines -sigfile signature
gh api "repos/brmble/brmble_rust/commits/$tag" --jq .sha    # the commit of step 2
```

   `openssl` has to say `Signature Verified Successfully`. Unzipped, `Brmble.exe --check-update FILE.update FILE.zip` asks the program itself. That opens no window, reads no settings and ends with code 0.

   **The signature is about the zip only.** `installer` makes `Brmble-Setup.exe` from that zip and compares every file that it installs with it. That finds a mix-up, and not a bad tool in that job. Whatever is installed only takes signed updates.

## What happens if

| If | Then |
|---|---|
| Nobody approves | The run waits, for 30 days at most, and then fails. Nothing is signed or published |
| The owner rejects it | The run fails. The same |
| The approval comes hours or days later | The files of that run are signed, from its own commit. If a higher version came out in the meantime, nobody is offered this one: a program takes the highest version, and only if that is higher than its own |
| `main` moved on in the meantime | The same. The tag is on the commit that was built, and not on the newest one |
| The signature is wrong, or the key in the program is another one | `verify` is red and `publish` does not run |
| The files are not the ones that were signed | `verify` is red. `publish` compares them once more, before it asks GitHub for anything |
| `installer` is red, or its installer is from another zip | `publish` does not run, or is red before it asks GitHub for anything. There is no release without an installer |
| Two runs are started | Two versions with two numbers, and each needs its own approval |
| The jobs of a run are started again after its release | GitHub refuses the tag, which exists. `publish` is red, and nothing changes. It is the same if the release was deleted, **as long as its tag is there** |
| `publish` stops halfway | There can be a tag without a complete release. No program takes a release without its `.update`. Start a new run, which gets the next number. **Only when that version is out,** delete the tag of this one, and its release if there is one. In the other order somebody who starts `publish` again would put this version out after all, and it would be the highest |

## The first signed release

A version from before it, up to `test.34`, has no key and never looks for another one. So **everybody has to download this one by hand**, as before.

1. Release it as above. If `verify` is red, nothing went out. **First read in its log what the program said.** A name, size, hash or version that is not right, or a zip that cannot be unpacked, is a fault in the files or in the workflow, and the key stays. Only if it says "its signature is not right", the two halves of the key do not belong together. Then the secret is removed, a new key is made with `make-key.sh`, and its public half comes into the program. **That is only free of cost before the first signed release.** After it, everybody would have to download by hand once more.
2. Unzip it into a new folder and keep the old one. Both use the same settings, so close the old one first.
3. Look: there is no message about a new version. The settings have "New versions of Brmble", and it says that the last answer came just now. Connect, speak and listen for a minute.

## The first real update

It takes a second signed release. That can be of the same commit, because each run has its own number. Then nothing but the number differs, and what goes wrong is the update itself.

1. The first signed version, A, runs from its own folder on a PC where the owner agrees to it.
2. Release B as above, with a yes of its own.
3. Close A and start it again, because it asks at its start and then every 3 hours. It says "Brmble B is there. You have A".
4. Connect to a server: the message is still there, without a button. Leave again.
5. Click "Update". It shows how many MB are there, and then says that B is ready. Nothing has changed yet: closed and started again, it is still A, and offers B once more. Click "Update" again, and then "Restart".
6. The window closes, and opens again within a few seconds. The last line of the settings says B, and the servers and settings are the same.
7. A minute later the folder "Brmble update" next to `Brmble.exe` is gone.
8. In the settings, click "Do not look", and start it again: "New versions of Brmble" stays at that choice.

If B did not start, A comes back within about a minute and says so. That is no failure of the update, but one of B.

**The first update of an installed copy** is tried by hand too, because the tests of the installer only lay out what an update leaves. Install A with its `Brmble-Setup.exe`, on a PC where the owner agrees to it, and do steps 3 to 7. Then remove "Brmble Voice" in the settings of Windows and say no to the question: `%LocalAppData%\Programs\Brmble Voice` is gone, and `%LocalAppData%\Brmble Voice` is there.

## Going back

There is no way to a lower version: a program only takes a higher one. So:

1. **Stop it from spreading:** delete the release. `gh release delete TAG --yes`. From then on nobody is offered it. Who has it already keeps it. **The tag stays:** the signed files are still in the run, and only the tag stops `publish` from putting them out again, without a new approval, if somebody starts that job once more.
2. **Repair it:** undo the change on `main`, and make the next release. Its number is higher, so everybody gets it, also those who have the bad one.
3. **If the bad version cannot update itself any more,** those who have it need the next one by hand. That is why the first real update is tried before more people get a signed version.
4. **By hand, for one person:** close Brmble and unzip the older version into a new folder, or start its `Brmble-Setup.exe`. The settings stay.

If somebody else may have the secret half: remove the secret in the environment first, so that nothing more can be signed there. A signature that was made elsewhere still counts for every program with this key, so then everybody has to download a version with a new key by hand.
