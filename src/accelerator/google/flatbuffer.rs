/// Bytes before the fields of a table or the items of a vector.
const HEADER: usize = 4;

/// Writes a flatbuffer from its root to its leaves. Parents come first and are linked to their children afterwards, since
/// references only point forward.
///
/// Every field takes four bytes, also smaller ones: readers only follow the offsets.
pub struct Flatbuffer(Vec<u8>);

impl Flatbuffer {
    /// Starts with the reference to the root and the four letters that name the format.
    pub fn new(format: &[u8; 4]) -> Self {
        Self([&[0; 4], format.as_slice()].concat())
    }

    pub fn finish(
        mut self,
        root: usize,
    ) -> Vec<u8> {
        self.0[..4].copy_from_slice(&(root as u32).to_le_bytes());
        self.0
    }

    /// Fields by their number in the schema: `None` keeps the default, and a reference stays zero until [`Self::link`].
    pub fn table(
        &mut self,
        fields: &[Option<u32>],
    ) -> usize {
        let offsets_bytes = 4 + 2 * fields.len();
        self.align(4, offsets_bytes);
        let table_bytes = HEADER + 4 * fields.len();
        for size in [offsets_bytes, table_bytes] {
            self.0.extend((size as u16).to_le_bytes());
        }
        for (index, field) in fields.iter().enumerate() {
            let offset = field.map_or(0, |_| HEADER + 4 * index);
            self.0.extend((offset as u16).to_le_bytes());
        }
        let table = self.0.len();
        self.word(offsets_bytes as u32);
        for field in fields {
            self.word(field.unwrap_or(0));
        }
        table
    }

    pub fn words(
        &mut self,
        items: impl ExactSizeIterator<Item = u32>,
    ) -> usize {
        self.align(4, 0);
        let vector = self.0.len();
        self.word(items.len() as u32);
        items.for_each(|item| self.word(item));
        vector
    }

    pub fn references(
        &mut self,
        count: usize,
    ) -> usize {
        self.words((0..count).map(|_| 0))
    }

    /// `count` items of `bytes / count` bytes each.
    pub fn bytes(
        &mut self,
        count: usize,
        bytes: &[u8],
    ) -> usize {
        self.align(16, HEADER);
        let vector = self.0.len();
        self.word(count as u32);
        self.0.extend(bytes);
        vector
    }

    /// Points field or item `index` of `parent` to `child`.
    pub fn link(
        &mut self,
        parent: usize,
        index: usize,
        child: usize,
    ) {
        let position = parent + HEADER + 4 * index;
        self.0[position..position + 4].copy_from_slice(&((child - position) as u32).to_le_bytes());
    }

    fn word(
        &mut self,
        word: u32,
    ) {
        self.0.extend(word.to_le_bytes());
    }

    /// Pads so that what follows the next `ahead` bytes is aligned.
    fn align(
        &mut self,
        alignment: usize,
        ahead: usize,
    ) {
        self.0.resize((self.0.len() + ahead).next_multiple_of(alignment) - ahead, 0);
    }
}
