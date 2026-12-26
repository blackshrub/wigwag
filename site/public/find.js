// Runs before the first paint: with a search in the address the list stays unseen until it is applied.
if (new URLSearchParams(location.search).get('find')) document.documentElement.classList.add('finding');
