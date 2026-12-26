// What to press on the phone. The same words in the dashboard and on the page of a link.
const There = (p: { phone: string }) => (
  <>
    <li>
      Open WhatsApp on {p.phone}. On an iPhone go to <b>Settings</b>, on Android tap the three dots at the top.
    </li>
    <li>
      Choose <b>Linked devices</b>, then <b>Link a device</b>. The phone may ask you to confirm that it is you.
    </li>
  </>
);
export const ScanSteps = () => (
  <ol class="steps">
    <There phone="the phone you want to link" />
    <li>Scan this code.</li>
  </ol>
);
export const PairSteps = () => (
  <ol class="steps">
    <There phone="your phone" />
    <li>
      Tap <b>Link with phone number</b> and type the code above.
    </li>
  </ol>
);
