-- An offer's total, in doos, kept only on this device (the relay's offer
-- message does not carry it): the most this profile trades on the offer
-- over all its trades. NULL: no total, the offer stays until withdrawn.
ALTER TABLE exchange_offers ADD COLUMN total_hns INTEGER;
